package io.github.pluseight8.tapshiftarm64;

import android.app.Activity;
import android.graphics.Bitmap;
import android.graphics.Color;
import android.graphics.PixelFormat;
import android.os.Bundle;
import android.os.Handler;
import android.os.Looper;
import android.view.PixelCopy;
import android.view.Surface;
import android.view.SurfaceHolder;
import android.view.SurfaceView;

import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

// Only used with the explicit display option on an isolated Android desktop.
// This activity is private to the instrumentation APK. PixelCopy reads its
// own buffer only. No display capture, account or access to other apps.
public final class ProbeSurface extends Activity implements SurfaceHolder.Callback {
    private final CountDownLatch ready = new CountDownLatch(1);
    private SurfaceView view;
    private volatile boolean invalid;
    private int width;
    private int height;
    private float refresh;

    @Override public void onCreate(Bundle state) {
        super.onCreate(state);
        view = new SurfaceView(this);
        view.getHolder().setFormat(PixelFormat.RGBA_8888);
        view.getHolder().addCallback(this);
        setContentView(view);
    }

    @Override public void surfaceCreated(SurfaceHolder holder) {
        refresh = view.getDisplay().getRefreshRate();
    }

    @Override public void surfaceChanged(SurfaceHolder holder, int format, int w, int h) {
        if (ready.getCount() != 0) {
            width = w;
            height = h;
            ready.countDown();
        } else if (w != width || h != height) {
            invalid = true;
        }
    }

    @Override public void surfaceDestroyed(SurfaceHolder holder) {
        invalid = true;
    }

    Surface awaitSurface(Bundle result) throws InterruptedException {
        if (!ready.await(5, TimeUnit.SECONDS) || invalid || width < 2 || height < 2
                || (long) width * height > 9000000) {
            throw new IllegalStateException("No stable SurfaceView");
        }
        result.putString("surface_view_size", width + "x" + height);
        result.putString("display_mode_hz", Float.toString(refresh));
        return view.getHolder().getSurface();
    }

    void checkLastFrame(int red) throws InterruptedException {
        Bitmap frame = Bitmap.createBitmap(width, height, Bitmap.Config.ARGB_8888);
        CountDownLatch done = new CountDownLatch(1);
        int[] status = {PixelCopy.ERROR_UNKNOWN};
        PixelCopy.request(view, frame, code -> {
            status[0] = code;
            done.countDown();
        }, new Handler(Looper.getMainLooper()));
        if (!done.await(3, TimeUnit.SECONDS)) {
            throw new IllegalStateException("PixelCopy timeout");
        }
        try {
            if (invalid || status[0] != PixelCopy.SUCCESS) {
                throw new IllegalStateException("SurfaceView changed or PixelCopy returned " + status[0]);
            }
            for (int y : new int[]{0, height / 2, height - 1}) {
                for (int x : new int[]{0, width / 2 - 1, width / 2, width - 1}) {
                    int colour = frame.getPixel(x, y);
                    boolean left = x < width / 2;
                    if (Color.alpha(colour) != 255 || Color.red(colour) != red
                            || Color.green(colour) != (left ? 255 : 0)
                            || Color.blue(colour) != (left ? 0 : 255)) {
                        throw new IllegalStateException("Last frame pixel " + x + "," + y
                                + " returned " + Integer.toHexString(colour));
                    }
                }
            }
        } finally {
            frame.recycle();
        }
    }
}
