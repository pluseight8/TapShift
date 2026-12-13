package io.github.pluseight8.tapshiftarm64;

import android.app.Activity;
import android.app.Instrumentation;
import android.os.Build;
import android.os.Bundle;
import android.os.Process;
import dalvik.annotation.optimization.CriticalNative;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;

public final class Arm64Probe extends Instrumentation {
    private static final long STEP = 0x9e3779b97f4a7c15L;
    private static final long MULTIPLIER = 0xd6e8feb86659fd93L;
    private Bundle options;

    @Override
    public void onCreate(Bundle arguments) {
        super.onCreate(arguments);
        options = arguments;
        start();
    }

    private static native long fold(long seed, int rounds);
    private static native long registered(long seed, int rounds);
    @CriticalNative
    private static native long critical(long seed, int rounds);
    @CriticalNative
    private static native long criticalByName(long seed, int rounds);
    private static native String tlsWorker(int index, int rounds);
    private static native String loaderWorker(int index);
    private static native boolean glesReadback(Bundle result);
    private static native boolean rgbaReadback(Bundle result);
    private static native boolean vulkanReadback(Bundle result, boolean prefill);

    private static long reference(long seed, int rounds) {
        long state = seed;
        for (int i = 0; i < rounds; ++i) {
            state = Long.rotateRight(state + STEP + i, 17) * MULTIPLIER;
        }
        return state;
    }

    @Override
    public void onStart() {
        Bundle result = new Bundle();
        String jni = options.getString("jni", "");
        String gpu = options.getString("gpu", "");
        if ((jni.equals("tls") || jni.equals("loader")) && gpu.isEmpty()) {
            runWorkers(jni, result);
            return;
        }
        if (!jni.isEmpty() && (!jni.equals("registered") || !gpu.isEmpty())) {
            result.putString("error", "Expected jni=registered, jni=tls or jni=loader without gpu");
            finish(Activity.RESULT_CANCELED, result);
            return;
        }
        if (!gpu.isEmpty()) {
            runGraphics(gpu, result);
            return;
        }
        try {
            long seed = Long.parseLong(options.getString("seed", "734126251"));
            int rounds = Integer.parseInt(options.getString("rounds", "200000"));
            if (rounds < 1 || rounds > 1000000) {
                throw new IllegalArgumentException("rounds must be between 1 and 1000000");
            }
            if (!Process.is64Bit()) {
                throw new IllegalStateException("Expected a 64-bit process");
            }
            System.loadLibrary("tapshift_arm64_probe");
            long start = System.nanoTime();
            long actual = fold(seed, rounds);
            long elapsed = System.nanoTime() - start;
            long expected = reference(seed, rounds);
            result.putString("abis", String.join(",", Build.SUPPORTED_ABIS));
            result.putString("seed", Long.toString(seed));
            result.putString("rounds", Integer.toString(rounds));
            result.putString("expected", Long.toHexString(expected));
            result.putString("native_elapsed_ns", Long.toString(elapsed));
            if (actual != expected) {
                throw new IllegalStateException("ARM64 computation did not match the reference");
            }
            result.putString("actual", Long.toHexString(actual));
            if (jni.equals("registered")) {
                System.loadLibrary("registered");
                long normal = registered(seed, rounds);
                if (normal != Long.rotateRight(seed + STEP + rounds, 17) * MULTIPLIER) {
                    throw new IllegalStateException("normal");
                }
                result.putString("registered", Long.toHexString(normal));
                long fast = critical(seed, rounds);
                if (fast != Long.rotateRight((seed ^ MULTIPLIER) + STEP + rounds, 17) * MULTIPLIER) {
                    throw new IllegalStateException("critical");
                }
                result.putString("critical", Long.toHexString(fast));
                if (Build.VERSION.SDK_INT >= 33) {
                    long named = criticalByName(seed, rounds);
                    if (named != Long.rotateRight((seed ^ STEP) + STEP + rounds, 17) * MULTIPLIER) {
                        throw new IllegalStateException("critical_by_name");
                    }
                    result.putString("critical_by_name", Long.toHexString(named));
                }
                result.putString("tapshift_jni", "pass");
            }
            result.putString("tapshift_arm64", "pass");
            finish(Activity.RESULT_OK, result);
        } catch (RuntimeException | LinkageError error) {
            result.putString("tapshift_arm64", "fail");
            if (jni.equals("registered")) {
                result.putString("tapshift_jni", "fail");
            }
            result.putString("error", error instanceof IllegalStateException
                    ? error.getMessage() : error.toString());
            finish(Activity.RESULT_CANCELED, result);
        }
    }

    private void runWorkers(String mode, Bundle result) {
        final boolean loader = mode.equals("loader");
        final int rounds = 4096;
        String[] errors = new String[2];
        CountDownLatch done = new CountDownLatch(errors.length);
        boolean passed = false;
        try {
            if (!Process.is64Bit()) {
                throw new IllegalStateException("Expected a 64-bit process");
            }
            if (!loader && Build.VERSION.SDK_INT < 29) {
                throw new IllegalStateException("ELF TLS requires a 64-bit probe on API 29+");
            }
            for (int i = 0; i < errors.length; ++i) {
                final int index = i;
                Thread worker = new Thread(() -> {
                    try {
                        System.loadLibrary("tapshift_arm64_" + mode);
                        errors[index] = loader ? loaderWorker(index) : tlsWorker(index, rounds);
                    } catch (RuntimeException | LinkageError error) {
                        errors[index] = error.toString();
                    } finally {
                        done.countDown();
                    }
                }, mode + "-" + index);
                worker.setDaemon(true);
                worker.start();
            }
            if (!done.await(15, TimeUnit.SECONDS)) {
                throw new IllegalStateException(mode + " workers timed out");
            }
            if (loader) {
                result.putString("loader_dlopen", errors[0]);
                result.putString("loader_dlsym", errors[1]);
            }
            for (String status : errors) {
                if (!"pass".equals(status)) {
                    throw new IllegalStateException(status == null ? mode + " worker failed" : status);
                }
            }
            if (!loader) {
                result.putString("tls_rounds", Integer.toString(rounds));
                result.putString("tls_threads", "2 Java + 2 pthread");
            }
            passed = true;
        } catch (InterruptedException error) {
            Thread.currentThread().interrupt();
            result.putString(mode + "_error", "Interrupted");
        } catch (RuntimeException error) {
            result.putString(mode + "_error", error.toString());
        }
        result.putString("tapshift_" + mode, passed ? "pass" : "fail");
        finish(passed ? Activity.RESULT_OK : Activity.RESULT_CANCELED, result);
    }

    private static boolean readback(String gpu, Bundle result, boolean prefill) {
        boolean passed = false;
        try {
            if (gpu.equals("vulkan")) {
                System.loadLibrary("tapshift_arm64_vulkan");
                passed = vulkanReadback(result, prefill);
            } else {
                System.loadLibrary("tapshift_arm64_gles");
                passed = gpu.equals("rgba") ? rgbaReadback(result) : glesReadback(result);
            }
        } catch (RuntimeException | LinkageError error) {
            result.putString(gpu + "_error", error.toString());
        }
        result.putString("tapshift_" + gpu, passed ? "pass" : "fail");
        return passed;
    }

    private static boolean combinedReadback(Bundle result) {
        // Never reuse a previous round's success fields after reinitialization fails.
        final int rounds = 2;
        Bundle current = new Bundle();
        int completed = 0;
        while (completed < rounds) {
            current.clear();
            boolean gles = readback("gles", current, false);
            boolean vulkan = readback("vulkan", current, completed == 1);
            if (!gles || !vulkan) {
                result.putString("combined_error", "Round " + (completed + 1) + " failed"
                        + (gles ? "" : " GLES: " + current.getString("gles_error", "unknown"))
                        + (vulkan ? "" : " Vulkan: " + current.getString("vulkan_error", "unknown")));
                break;
            }
            ++completed;
        }
        result.putAll(current);
        result.putString("combined_rounds", Integer.toString(completed));
        return completed == rounds;
    }

    private void runGraphics(String gpu, Bundle result) {
        if (!gpu.equals("gles") && !gpu.equals("rgba") && !gpu.equals("vulkan")
                && !gpu.equals("combined")) {
            result.putString("error", "Expected gpu=gles, gpu=rgba, gpu=vulkan or gpu=combined");
            finish(Activity.RESULT_CANCELED, result);
            return;
        }
        result.putString("abis", String.join(",", Build.SUPPORTED_ABIS));
        boolean passed;
        if (!Process.is64Bit()) {
            result.putString(gpu + "_error", "Expected a 64-bit process");
            result.putString("tapshift_" + gpu, "fail");
            if (gpu.equals("combined")) result.putString("combined_rounds", "0");
            passed = false;
        } else if (gpu.equals("combined")) {
            passed = combinedReadback(result);
            result.putString("tapshift_combined", passed ? "pass" : "fail");
        } else {
            passed = readback(gpu, result, Boolean.parseBoolean(options.getString("cpu_prefill", "false")));
        }
        finish(passed ? Activity.RESULT_OK : Activity.RESULT_CANCELED, result);
    }
}
