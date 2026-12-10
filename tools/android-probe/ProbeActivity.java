package io.github.pluseight8.tapshiftprobe;

import android.app.Activity;
import android.opengl.GLES20;
import android.opengl.GLSurfaceView;
import android.os.Bundle;
import android.os.SystemClock;
import android.util.Log;
import android.view.Display;
import android.view.InputDevice;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.WindowManager;
import java.util.Arrays;
import java.util.concurrent.atomic.AtomicReference;
import javax.microedition.khronos.egl.EGLConfig;
import javax.microedition.khronos.opengles.GL10;

public final class ProbeActivity extends Activity {
    private static final String TAG = "TapShiftProbe";
    private final AtomicReference<Sample> input = new AtomicReference<>();
    private GLSurfaceView surface;
    private boolean stickOutsideCenter;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        getWindow().addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON);
        String run = getIntent().getStringExtra("run");
        if (run == null || !run.matches("[a-f0-9]{16}")) {
            run = "interactive";
        }
        int seconds = Math.max(3, Math.min(60, getIntent().getIntExtra("seconds", 15)));
        Display.Mode mode = getWindowManager().getDefaultDisplay().getMode();
        Log.i(TAG, run + " display " + mode.getPhysicalWidth() + "x" + mode.getPhysicalHeight()
                + "@" + mode.getRefreshRate());
        surface = new GLSurfaceView(this);
        surface.setEGLContextClientVersion(2);
        surface.setRenderer(new Workload(run, seconds));
        surface.setFocusableInTouchMode(true);
        setContentView(surface);
        surface.requestFocus();
    }

    @Override protected void onResume() {
        super.onResume();
        surface.onResume();
    }

    @Override protected void onPause() {
        surface.onPause();
        input.set(null);
        stickOutsideCenter = false;
        super.onPause();
    }

    private void sample(String kind, long eventTime) {
        input.compareAndSet(null, new Sample(kind, eventTime, SystemClock.uptimeMillis()));
    }

    @Override public boolean dispatchKeyEvent(KeyEvent event) {
        if (event.getAction() == KeyEvent.ACTION_DOWN && event.getRepeatCount() == 0) {
            boolean gamepad = event.isFromSource(InputDevice.SOURCE_GAMEPAD)
                    || event.isFromSource(InputDevice.SOURCE_JOYSTICK);
            sample(gamepad ? "gamepad-key" : "key", event.getEventTime());
        }
        return super.dispatchKeyEvent(event);
    }

    @Override public boolean dispatchTouchEvent(MotionEvent event) {
        if (event.getActionMasked() == MotionEvent.ACTION_DOWN) {
            sample(event.isFromSource(InputDevice.SOURCE_MOUSE) ? "mouse" : "touch",
                    event.getEventTime());
        }
        return super.dispatchTouchEvent(event);
    }

    @Override public boolean dispatchGenericMotionEvent(MotionEvent event) {
        if (event.isFromSource(InputDevice.SOURCE_MOUSE)
                && event.getActionMasked() == MotionEvent.ACTION_BUTTON_PRESS) {
            sample("mouse", event.getEventTime());
        } else if (event.isFromSource(InputDevice.SOURCE_JOYSTICK)
                && event.getActionMasked() == MotionEvent.ACTION_MOVE) {
            float x = event.getAxisValue(MotionEvent.AXIS_X);
            float y = event.getAxisValue(MotionEvent.AXIS_Y);
            boolean outside = x * x + y * y > 0.25f;
            if (outside && !stickOutsideCenter) {
                sample("gamepad-stick", event.getEventTime());
            }
            stickOutsideCenter = outside;
        }
        return super.dispatchGenericMotionEvent(event);
    }

    private static final class Sample {
        final String kind;
        final long event;
        final long dispatch;

        Sample(String kind, long event, long dispatch) {
            this.kind = kind;
            this.event = event;
            this.dispatch = dispatch;
        }
    }

    private final class Workload implements GLSurfaceView.Renderer {
        private final String run;
        private final long durationNs;
        private final long[] intervals = new long[32768];
        private long startedNs;
        private long previousNs;
        private int samples;
        private int frameCount;
        private int inputCount;
        private int width;
        private int height;
        private boolean finished;
        private boolean highlight;

        Workload(String run, int seconds) {
            this.run = run;
            durationNs = seconds * 1_000_000_000L;
        }

        @Override public void onSurfaceCreated(GL10 unused, EGLConfig config) {
            log("vendor " + GLES20.glGetString(GLES20.GL_VENDOR));
            log("renderer " + GLES20.glGetString(GLES20.GL_RENDERER));
            log("version " + GLES20.glGetString(GLES20.GL_VERSION));
        }

        @Override public void onSurfaceChanged(GL10 unused, int width, int height) {
            this.width = width;
            this.height = height;
            GLES20.glViewport(0, 0, width, height);
            log("size " + width + "x" + height);
        }

        @Override public void onDrawFrame(GL10 unused) {
            long nowNs = System.nanoTime();
            if (startedNs == 0) {
                startedNs = nowNs;
                previousNs = nowNs;
            }
            Sample event = input.getAndSet(null);
            if (event != null) {
                highlight = !highlight;
            }
            GLES20.glDisable(GLES20.GL_SCISSOR_TEST);
            GLES20.glClearColor(0.055f, 0.075f, 0.105f, 1f);
            GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT);
            GLES20.glEnable(GLES20.GL_SCISSOR_TEST);
            int tile = Math.max(1, Math.min(width, height) / 8);
            int x = (int) ((nowNs - startedNs) / 2_500_000L % Math.max(1, width - tile));
            for (int i = 0; i < 6; i++) {
                GLES20.glScissor((x + i * (tile + 18)) % Math.max(1, width), i * tile, tile, tile);
                GLES20.glClearColor(highlight ? 0.95f : 0.24f, 0.78f, highlight ? 0.21f : 0.63f, 1f);
                GLES20.glClear(GLES20.GL_COLOR_BUFFER_BIT);
            }
            long submitted = SystemClock.uptimeMillis();
            if (!finished && event != null && inputCount++ < 128) {
                log("input " + event.kind + " " + (event.dispatch - event.event)
                        + " " + (submitted - event.event));
            }
            if (finished) {
                return;
            }
            frameCount++;
            if (nowNs > previousNs && samples < intervals.length) {
                intervals[samples++] = nowNs - previousNs;
            }
            previousNs = nowNs;
            long elapsed = nowNs - startedNs;
            if (elapsed < durationNs) {
                return;
            }
            finished = true;
            Arrays.sort(intervals, 0, samples);
            if (samples > 0) {
                int median = (samples - 1) / 2;
                int p95 = (int) ((samples * 95L + 99) / 100) - 1;
                log("frames " + frameCount + " " + elapsed + " " + samples + " "
                        + intervals[median] + " " + intervals[p95] + " " + intervals[samples - 1]);
            }
            surface.setRenderMode(GLSurfaceView.RENDERMODE_WHEN_DIRTY);
            runOnUiThread(() -> getWindow().clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON));
        }

        private void log(String message) {
            Log.i(TAG, run + " " + message);
        }
    }
}
