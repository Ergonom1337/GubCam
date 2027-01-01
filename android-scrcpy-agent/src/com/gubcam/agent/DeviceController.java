package com.gubcam.agent;

import android.content.ClipData;
import android.os.IBinder;
import android.view.KeyEvent;

import java.lang.reflect.Method;

/**
 * Privileged shell-level device controls ({@code Turn Screen Off}, {@code Stay Awake},
 * status bar panels, rotation lock, and {@code IClipboard} bridge with echo suppression).
 */
final class DeviceController {
    private static final int POWER_MODE_OFF = 0;
    private static final int POWER_MODE_NORMAL = 2;
    private static final String SHELL_PKG = "com.android.shell";

    private volatile boolean screenOffActive = false;
    private volatile String prevStayAwakeValue = null;
    private volatile long lastClipboardHash = 0L;
    private volatile long clipboardSeq = 1L;
    private InputInjector injector;

    void setInputInjector(InputInjector injector) {
        this.injector = injector;
    }

    void handleSystemControl(ProtoCodec.SystemControlMsg msg) {
        if (msg == null) return;
        switch (msg.opcode) {
            case 1: if (injector != null) injector.injectKeyTap(KeyEvent.KEYCODE_HOME); break;
            case 2: if (injector != null) injector.injectKeyTap(KeyEvent.KEYCODE_BACK); break;
            case 3: if (injector != null) injector.injectKeyTap(KeyEvent.KEYCODE_APP_SWITCH); break;
            case 4: if (injector != null) injector.injectKeyTap(KeyEvent.KEYCODE_POWER); break;
            case 5: if (injector != null) injector.injectKeyTap(KeyEvent.KEYCODE_VOLUME_UP); break;
            case 6: if (injector != null) injector.injectKeyTap(KeyEvent.KEYCODE_VOLUME_DOWN); break;
            case 7: invokeStatusBar("expandNotificationsPanel"); break;
            case 8: invokeStatusBar("expandSettingsPanel", String.class, null); break;
            case 9: invokeStatusBar("collapsePanels"); break;
            case 10: rotateDevice(); break;
            case 11: setScreenPowerMode(msg.arg); break;
            case 12: setStayAwake(msg.arg); break;
            default: break;
        }
    }

    private static volatile Class<?> cachedDisplayControlClass;
    private static volatile boolean displayControlAttempted = false;

    private static String unwrapThrowable(Throwable t) {
        Throwable cause = (t instanceof java.lang.reflect.InvocationTargetException && t.getCause() != null)
                ? t.getCause()
                : t;
        return cause.toString();
    }

    private static synchronized Class<?> loadDisplayControlClass() {
        if (displayControlAttempted) {
            return cachedDisplayControlClass;
        }
        displayControlAttempted = true;
        try {
            Class<?> clf = Class.forName("com.android.internal.os.ClassLoaderFactory");
            Method createCl = clf.getDeclaredMethod(
                    "createClassLoader",
                    String.class, String.class, String.class,
                    ClassLoader.class, int.class, boolean.class, String.class);
            createCl.setAccessible(true);
            ClassLoader servicesCl = (ClassLoader) createCl.invoke(
                    null,
                    "/system/framework/services.jar",
                    null,
                    null,
                    ClassLoader.getSystemClassLoader(),
                    0,
                    true,
                    null);
            Class<?> dc = servicesCl.loadClass("com.android.server.display.DisplayControl");
            // Android 14+ stores DisplayControl native methods inside libandroid_servers.so.
            Method loadMethod = Runtime.class.getDeclaredMethod("loadLibrary0", Class.class, String.class);
            loadMethod.setAccessible(true);
            loadMethod.invoke(Runtime.getRuntime(), dc, "android_servers");
            cachedDisplayControlClass = dc;
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] DisplayControl services.jar load failed: " + unwrapThrowable(t));
        }
        return cachedDisplayControlClass;
    }

    void setScreenPowerMode(boolean off) {
        try {
            IBinder displayToken = getInternalDisplayToken();
            if (displayToken == null) return;
            Class<?> sc = Class.forName("android.view.SurfaceControl");
            Method setMode = sc.getMethod("setDisplayPowerMode", IBinder.class, int.class);
            setMode.invoke(null, displayToken, off ? POWER_MODE_OFF : POWER_MODE_NORMAL);
            screenOffActive = off;
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] setDisplayPowerMode failed: " + unwrapThrowable(t));
        }
    }

    private IBinder getInternalDisplayToken() {
        // Android 14+ (API 34+): load DisplayControl from /system/framework/services.jar + libandroid_servers.so.
        if (android.os.Build.VERSION.SDK_INT >= 34) {
            Class<?> dc = loadDisplayControlClass();
            if (dc != null) {
                try {
                    long[] ids = (long[]) dc.getMethod("getPhysicalDisplayIds").invoke(null);
                    if (ids != null && ids.length > 0) {
                        return (IBinder) dc.getMethod("getPhysicalDisplayToken", long.class).invoke(null, ids[0]);
                    }
                } catch (Throwable t) {
                    System.err.println("[gubcam-agent] DisplayControl token query failed: " + unwrapThrowable(t));
                }
            }
        }

        // Direct classpath DisplayControl fallback
        try {
            Class<?> dc = Class.forName("com.android.server.display.DisplayControl");
            long[] ids = (long[]) dc.getMethod("getPhysicalDisplayIds").invoke(null);
            if (ids != null && ids.length > 0) {
                return (IBinder) dc.getMethod("getPhysicalDisplayToken", long.class).invoke(null, ids[0]);
            }
        } catch (Throwable ignored) {}

        // Android 11-13: SurfaceControl.getPhysicalDisplayIds()/getPhysicalDisplayToken() or getInternalDisplayToken()
        try {
            Class<?> sc = Class.forName("android.view.SurfaceControl");
            try {
                long[] ids = (long[]) sc.getMethod("getPhysicalDisplayIds").invoke(null);
                if (ids != null && ids.length > 0) {
                    return (IBinder) sc.getMethod("getPhysicalDisplayToken", long.class).invoke(null, ids[0]);
                }
            } catch (Throwable ignored) {}
            return (IBinder) sc.getMethod("getInternalDisplayToken").invoke(null);
        } catch (Throwable ignored) {}
        return null;
    }

    void setStayAwake(boolean enabled) {
        try {
            if (enabled && prevStayAwakeValue == null) {
                prevStayAwakeValue = runSettingsCommand("get", "global", "stay_on_while_plugged_in");
                if (prevStayAwakeValue == null || prevStayAwakeValue.isEmpty() || "null".equals(prevStayAwakeValue)) {
                    prevStayAwakeValue = "0";
                }
            }
            // 7 = BATTERY_PLUGGED_AC | USB | WIRELESS
            String val = enabled ? "7" : (prevStayAwakeValue != null ? prevStayAwakeValue : "0");
            runSettingsCommand("put", "global", "stay_on_while_plugged_in", val);
            if (!enabled) {
                prevStayAwakeValue = null;
            }
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] setStayAwake failed: " + t.getMessage());
        }
    }

    private String runSettingsCommand(String... args) {
        Process p = null;
        try {
            String[] cmd = new String[args.length + 1];
            cmd[0] = "settings";
            System.arraycopy(args, 0, cmd, 1, args.length);
            p = Runtime.getRuntime().exec(cmd);
            java.io.BufferedReader br = new java.io.BufferedReader(
                    new java.io.InputStreamReader(p.getInputStream(), java.nio.charset.StandardCharsets.UTF_8));
            String line = br.readLine();
            br.close();
            p.getErrorStream().close();
            p.getOutputStream().close();
            p.waitFor();
            return line != null ? line.trim() : null;
        } catch (Throwable ignored) {
            return null;
        } finally {
            if (p != null) {
                try { p.destroy(); } catch (Throwable ignored) {}
            }
        }
    }

    private void invokeStatusBar(String methodName) {
        try {
            Object svc = getBinderService("statusbar", "com.android.internal.statusbar.IStatusBarService$Stub");
            if (svc != null) {
                svc.getClass().getMethod(methodName).invoke(svc);
            }
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] StatusBar." + methodName + " failed: " + t.getMessage());
        }
    }

    private void invokeStatusBar(String methodName, Class<?> paramType, Object arg) {
        try {
            Object svc = getBinderService("statusbar", "com.android.internal.statusbar.IStatusBarService$Stub");
            if (svc != null) {
                svc.getClass().getMethod(methodName, paramType).invoke(svc, arg);
            }
        } catch (Throwable ignored) {}
    }

    private void rotateDevice() {
        try {
            Object wm = getBinderService("window", "android.view.IWindowManager$Stub");
            if (wm != null) {
                int current = (int) wm.getClass().getMethod("getDefaultDisplayRotation").invoke(wm);
                int next = (current == 0 || current == 2) ? 1 : 0;
                // Android 14+ (API 34+): freezeDisplayRotation(int, int, String) or freezeRotation(int, String)
                try {
                    wm.getClass().getMethod("freezeDisplayRotation", int.class, int.class, String.class)
                            .invoke(wm, 0, next, "gubcam");
                    return;
                } catch (NoSuchMethodException ignored) {}
                try {
                    wm.getClass().getMethod("freezeRotation", int.class, String.class)
                            .invoke(wm, next, "gubcam");
                    return;
                } catch (NoSuchMethodException ignored) {}
                wm.getClass().getMethod("freezeRotation", int.class).invoke(wm, next);
            }
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] rotateDevice failed: " + t.getMessage());
        }
    }

    private static Object[] buildClipboardArgs(Class<?>[] pt, ClipData clipToSet) {
        Object[] args = new Object[pt.length];
        boolean usedPkg = false;
        for (int i = 0; i < pt.length; i++) {
            Class<?> t = pt[i];
            if (ClipData.class.isAssignableFrom(t)) {
                if (clipToSet == null) return null;
                args[i] = clipToSet;
            } else if (t == String.class) {
                args[i] = usedPkg ? null : SHELL_PKG;
                usedPkg = true;
            } else if (t == int.class || t == Integer.class) {
                args[i] = 0;
            } else if (t == boolean.class || t == Boolean.class) {
                args[i] = Boolean.FALSE;
            } else {
                args[i] = null;
            }
        }
        return args;
    }

    boolean setClipboardText(String text) {
        if (text == null) return false;
        try {
            Object clipboard = getBinderService("clipboard", "android.content.IClipboard$Stub");
            if (clipboard == null) return false;
            ClipData data = ClipData.newPlainText("gubcam", text);
            lastClipboardHash = ProtoCodec.fnv1a64(text);

            // Try common IClipboard.setPrimaryClip signatures across Android 10-16+.
            for (Method m : clipboard.getClass().getMethods()) {
                if (!m.getName().equals("setPrimaryClip")) continue;
                Object[] args = buildClipboardArgs(m.getParameterTypes(), data);
                if (args == null) continue;
                try {
                    m.invoke(clipboard, args);
                    return true;
                } catch (Throwable ignored) {}
            }
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] setClipboardText failed: " + t.getMessage());
        }
        return false;
    }

    String pollClipboardChange() {
        try {
            Object clipboard = getBinderService("clipboard", "android.content.IClipboard$Stub");
            if (clipboard == null) return null;
            ClipData clip = null;
            for (Method m : clipboard.getClass().getMethods()) {
                if (!m.getName().equals("getPrimaryClip")) continue;
                Object[] args = buildClipboardArgs(m.getParameterTypes(), null);
                if (args == null) continue;
                try {
                    clip = (ClipData) m.invoke(clipboard, args);
                    break;
                } catch (Throwable ignored) {}
            }
            if (clip == null || clip.getItemCount() == 0) return null;
            CharSequence cs = clip.getItemAt(0).getText();
            if (cs == null) return null;
            String text = cs.toString();
            long h = ProtoCodec.fnv1a64(text);
            if (h != lastClipboardHash) {
                lastClipboardHash = h;
                return text;
            }
        } catch (Throwable ignored) {}
        return null;
    }

    long nextClipboardSeq() {
        return clipboardSeq++;
    }

    private Object getBinderService(String serviceName, String stubClassName) throws Exception {
        Class<?> sm = Class.forName("android.os.ServiceManager");
        IBinder binder = (IBinder) sm.getMethod("getService", String.class).invoke(null, serviceName);
        if (binder == null) return null;
        Class<?> stub = Class.forName(stubClassName);
        return stub.getMethod("asInterface", IBinder.class).invoke(null, binder);
    }

    synchronized void cleanup() {
        if (screenOffActive) {
            setScreenPowerMode(false);
        }
        if (prevStayAwakeValue != null) {
            setStayAwake(false);
        }
    }
}
