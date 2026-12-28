package org.hifiaudio;

import android.content.Context;
import android.media.AudioAttributes;
import android.media.AudioDeviceInfo;
import android.media.AudioFormat;
import android.media.AudioManager;
import android.media.AudioMixerAttributes;
import android.media.AudioTrack;
import android.os.Build;
import java.nio.ByteBuffer;

/** Install once in the host process. Only the application AudioManager is retained. */
public final class AudioOutput {
    private final AudioManager manager;

    public static void install(Context context) {
        System.loadLibrary("hifi_audio");
        Context app = context.getApplicationContext();
        AudioManager manager = (app != null ? app : context).getSystemService(AudioManager.class);
        if (manager == null || !nativeInstall(new AudioOutput(manager)))
            throw new IllegalStateException("Unable to initialize HiFi Audio");
    }

    private AudioOutput(AudioManager manager) { this.manager = manager; }
    private static native boolean nativeInstall(AudioOutput output);

    // Called from Rust on the playback thread. Keep these classes in the AAR's R8 rules.
    private Object open(int rate, int channels, int sample, int id, boolean direct) {
        int encoding;
        switch (sample) {
            case 1: encoding = AudioFormat.ENCODING_PCM_8BIT; break;
            case 2: encoding = AudioFormat.ENCODING_PCM_16BIT; break;
            case 3: encoding = AudioFormat.ENCODING_PCM_24BIT_PACKED; break;
            case 4: encoding = AudioFormat.ENCODING_PCM_32BIT; break;
            case 5: encoding = AudioFormat.ENCODING_PCM_FLOAT; break;
            default: throw new IllegalArgumentException("AudioTrack does not support this encoding");
        }
        if ((sample == 3 || sample == 4) && Build.VERSION.SDK_INT < 31)
            throw new IllegalArgumentException("Integer 24/32-bit AudioTrack requires API 31");
        int mask = channels == 1 ? AudioFormat.CHANNEL_OUT_MONO : AudioFormat.CHANNEL_OUT_STEREO;
        AudioFormat format = new AudioFormat.Builder().setSampleRate(rate)
                .setChannelMask(mask).setEncoding(encoding).build();
        AudioDeviceInfo device = null;
        if (id != 0) {
            for (AudioDeviceInfo d : manager.getDevices(AudioManager.GET_DEVICES_OUTPUTS))
                if (d.getId() == id) device = d;
            if (device == null) throw new IllegalArgumentException("Output device disconnected");
        }
        Track session = new Track(device);
        try {
            if (direct) {
                if (device == null || Build.VERSION.SDK_INT < 34)
                    throw new UnsupportedOperationException("Direct USB needs API 34+ and an output device ID");
                session.mixer = new UsbMixer(manager, device, session.attrs, format);
                session.mixer.enable();
            }
            int stride = channels * (sample <= 3 ? sample : 4);
            int min = AudioTrack.getMinBufferSize(rate, mask, encoding);
            int capacity = Math.max(min, Math.multiplyExact(stride, rate / 10));
            AudioTrack t = new AudioTrack.Builder().setAudioAttributes(session.attrs)
                    .setAudioFormat(format).setTransferMode(AudioTrack.MODE_STREAM)
                    .setBufferSizeInBytes(capacity).build();
            session.track = t;
            if (t.getState() != AudioTrack.STATE_INITIALIZED || t.getSampleRate() != rate ||
                    t.getChannelConfiguration() != mask || t.getAudioFormat() != encoding)
                throw new IllegalStateException("AudioTrack format mismatch");
            if (device != null && !t.setPreferredDevice(device))
                throw new IllegalStateException("AudioTrack rejected selected output");
            if (Build.VERSION.SDK_INT >= 31) t.setStartThresholdInFrames(1);
            t.play();
            session.checkRoute();
            return session;
        } catch (RuntimeException e) {
            session.close();
            throw e;
        }
    }

    private static final class Track {
        final AudioAttributes attrs = new AudioAttributes.Builder()
                .setUsage(AudioAttributes.USAGE_MEDIA)
                .setContentType(AudioAttributes.CONTENT_TYPE_MUSIC).build();
        final AudioDeviceInfo device;
        AudioTrack track;
        UsbMixer mixer;
        long wraps, last;
        Track(AudioDeviceInfo device) { this.device = device; }

        void checkRoute() {
            if (device == null) return;
            AudioDeviceInfo active = track.getRoutedDevice();
            if (active == null || active.getId() != device.getId())
                throw new IllegalStateException("AudioTrack is not routed to the requested device");
            if (mixer != null && !mixer.active())
                throw new IllegalStateException("USB bit-perfect mixer no longer active");
        }

        int write(ByteBuffer data) {
            checkRoute();
            return track.write(data, data.remaining(), AudioTrack.WRITE_NON_BLOCKING);
        }

        long position() {
            checkRoute();
            if (track.getPlayState() != AudioTrack.PLAYSTATE_PLAYING)
                throw new IllegalStateException("AudioTrack stopped");
            long head = track.getPlaybackHeadPosition() & 0xffff_ffffL;
            if (head < last) {
                if (last - head < (1L << 31)) throw new IllegalStateException("AudioTrack playback head reset");
                wraps += 1L << 32;
            }
            last = head;
            return wraps + head;
        }

        void close() {
            try {
                if (track != null) {
                    try {
                        if (track.getPlayState() == AudioTrack.PLAYSTATE_PLAYING) track.pause();
                        track.flush();
                    } finally { track.release(); }
                }
            } finally {
                if (mixer != null) mixer.restore();
            }
        }
    }

    // Keep API 34 types out of the methods executed on older devices.
    private static final class UsbMixer {
        final AudioManager manager;
        final AudioDeviceInfo device;
        final AudioAttributes attrs;
        final AudioMixerAttributes wanted, previous;
        boolean set;

        UsbMixer(AudioManager manager, AudioDeviceInfo device, AudioAttributes attrs, AudioFormat format) {
            this.manager = manager;
            this.device = device;
            this.attrs = attrs;
            int type = device.getType();
            if (type != AudioDeviceInfo.TYPE_USB_DEVICE && type != AudioDeviceInfo.TYPE_USB_HEADSET &&
                    type != AudioDeviceInfo.TYPE_USB_ACCESSORY)
                throw new IllegalArgumentException("A USB audio output is required");
            previous = manager.getPreferredMixerAttributes(attrs, device);
            for (AudioMixerAttributes m : manager.getSupportedMixerAttributes(device)) {
                AudioFormat f = m.getFormat();
                if (m.getMixerBehavior() == AudioMixerAttributes.MIXER_BEHAVIOR_BIT_PERFECT &&
                        f.getSampleRate() == format.getSampleRate() &&
                        f.getChannelMask() == format.getChannelMask() && f.getEncoding() == format.getEncoding()) {
                    wanted = m;
                    return;
                }
            }
            throw new UnsupportedOperationException("USB output has no matching BIT_PERFECT profile");
        }

        void enable() {
            set = manager.setPreferredMixerAttributes(attrs, device, wanted);
            if (!set || !active()) throw new IllegalStateException("USB mixer refused direct output");
        }
        boolean active() { return wanted.equals(manager.getPreferredMixerAttributes(attrs, device)); }
        void restore() {
            if (set && active()) {
                if (previous == null) manager.clearPreferredMixerAttributes(attrs, device);
                else manager.setPreferredMixerAttributes(attrs, device, previous);
            }
        }
    }
}
