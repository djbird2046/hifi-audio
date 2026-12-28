//! JavaVM bootstrap and AudioTrack streaming. JNI local references are bounded
//! per call, even on a permanently attached Rust playback thread.
use super::output::{Opened, Sink};
use crate::{Backend, Error, Mode, PcmFormat, Result, Route};
use jni::{
    JNIEnv, JavaVM,
    errors::Result as JResult,
    objects::{GlobalRef, JObject, JValue},
};
use std::sync::OnceLock;

struct Host {
    vm: JavaVM,
    factory: GlobalRef,
}
static HOST: OnceLock<Host> = OnceLock::new();

/// Called by the JNI export of the library the application loaded.
///
/// # Safety
/// Pass only the bundled AudioOutput factory from the current VM. Its Track
/// must read each direct PCM buffer synchronously without retaining or
/// mutating it. Third-party implementations must not be substituted.
pub unsafe fn install(env: JNIEnv<'_>, factory: JObject<'_>) -> bool {
    if factory.is_null() {
        return false;
    }
    let (Ok(vm), Ok(factory)) = (env.get_java_vm(), env.new_global_ref(factory)) else {
        return false;
    };
    HOST.get_or_init(|| Host { vm, factory });
    true
}

fn jni_call<T>(f: impl FnOnce(&mut JNIEnv<'_>) -> JResult<T>) -> Result<T> {
    let host = HOST
        .get()
        .ok_or_else(|| Error::Unavailable("call AudioOutput.install(context) first".into()))?;
    let mut env = host
        .vm
        .attach_current_thread_permanently()
        .map_err(|e| Error::Output(e.to_string()))?;
    let r = env.with_local_frame(16, f);
    match r {
        Ok(v) => Ok(v),
        Err(e) => {
            let mut reason = e.to_string();
            if let Ok(ex) = env.exception_occurred() {
                let _ = env.exception_clear();
                if !ex.is_null() {
                    let text: JResult<String> = env.with_local_frame(8, |env| {
                        let msg = env
                            .call_method(&ex, "toString", "()Ljava/lang/String;", &[])?
                            .l()?;
                        let string = jni::objects::JString::from(msg);
                        Ok(env.get_string(&string)?.into())
                    });
                    if let Ok(message) = text {
                        reason = message;
                    }
                    let _ = env.exception_clear();
                    let _ = env.delete_local_ref(ex);
                }
            }
            Err(Error::Output(format!("AudioTrack: {reason}")))
        }
    }
}

struct Track {
    obj: GlobalRef,
    stride: usize,
    submitted: u64,
}

pub(super) fn open(fmt: PcmFormat, device: Option<&str>, mode: Mode) -> Result<Opened> {
    let id = match device {
        None => 0,
        Some(id) => id.parse::<i32>().ok().filter(|n| *n > 0).ok_or_else(|| {
            Error::Unavailable("expected positive Android audio device ID".into())
        })?,
    };
    let direct = mode != Mode::Standard;
    let obj = jni_call(|env| {
        let obj = env
            .call_method(
                HOST.get().unwrap().factory.as_obj(),
                "open",
                "(IIIIZ)Ljava/lang/Object;",
                &[
                    JValue::Int(fmt.sample_rate as _),
                    JValue::Int(fmt.channels() as _),
                    JValue::Int(fmt.sample_format as _),
                    JValue::Int(id),
                    JValue::Bool(direct as _),
                ],
            )?
            .l()?;
        env.new_global_ref(obj)
    })
    .map_err(|e| Error::Unavailable(e.to_string()))?;
    Ok(Opened {
        sink: Box::new(Track {
            obj,
            stride: fmt.frame_bytes(),
            submitted: 0,
        }),
        backend: Backend::AudioTrack,
        route: if direct {
            Route::UsbDirect
        } else {
            Route::Shared
        },
        device_rate: direct.then_some(fmt.sample_rate),
    })
}

impl Sink for Track {
    fn write(&mut self, pcm: &[u8]) -> Result<usize> {
        let written = jni_call(|env| {
            // SAFETY: Java only reads this buffer during the synchronous write.
            // It never retains the direct buffer, and its local frame is popped
            // before the Rust borrow ends. No reference escapes the helper.
            let buffer = unsafe { env.new_direct_byte_buffer(pcm.as_ptr().cast_mut(), pcm.len())? };
            env.call_method(
                self.obj.as_obj(),
                "write",
                "(Ljava/nio/ByteBuffer;)I",
                &[JValue::Object(&buffer)],
            )?
            .i()
        })?;
        if written < 0 || written as usize % self.stride != 0 {
            return Err(Error::Output(format!(
                "AudioTrack write returned {written}"
            )));
        }
        let frames = written as usize / self.stride;
        self.submitted += frames as u64;
        Ok(frames)
    }
    fn queued(&mut self) -> Result<u64> {
        let head = jni_call(|env| {
            env.call_method(self.obj.as_obj(), "position", "()J", &[])?
                .j()
        })?;
        Ok(self.submitted.saturating_sub(head as u64))
    }
}
impl Drop for Track {
    fn drop(&mut self) {
        let _ = jni_call(|env| env.call_method(self.obj.as_obj(), "close", "()V", &[])?.v());
    }
}
