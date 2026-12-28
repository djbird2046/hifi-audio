package org.hifiaudio.localtest;

import android.app.Instrumentation;
import android.os.Bundle;
import org.hifiaudio.AudioOutput;

public final class Playback extends Instrumentation {
    private static native int runCheck(String dir);

    @Override public void onCreate(Bundle b) {
        super.onCreate(b);
        start();
    }

    @Override public void onStart() {
        Bundle result = new Bundle();
        try {
            AudioOutput.install(getTargetContext());
            System.loadLibrary("check");
            int code = runCheck(getTargetContext().getCacheDir().getPath());
            result.putString("result", code == 0 ? "PASS" : "failed line " + code);
            finish(code, result);
        } catch (Throwable t) {
            result.putString("result", t.toString());
            finish(1, result);
        }
    }
}
