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

    void setScreenPowerMode(boolean off) {
        try {
            IBinder displayToken = getInternalDisplayToken();
            if (displayToken == null) return;
            Class<?> sc = Class.forName("android.view.SurfaceControl");
            Method setMode = sc.getMethod("setDisplayPowerMode", IBinder.class, int.class);
            setMode.invoke(null, displayToken, off ? POWER_MODE_OFF : POWER_MODE_NORMAL);
            screenOffActive = off;
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] setDisplayPowerMode failed: " + t.getMessage());
        }
    }

    private IBinder getInternalDisplayToken() {
        // Android 14+: DisplayControl.getPhysicalDisplayTokens()
        try {
            Class<?> dc = Class.forName("com.android.server.display.DisplayControl");
            long[] ids = (long[]) dc.getMethod("getPhysicalDisplayIds").invoke(null);
            if (ids != null && ids.length > 0) {
                return (IBinder) dc.getMethod("getPhysicalDisplayToken", long.class).invoke(null, ids[0]);
            }
        } catch (Throwable ignored) {}

        // Android 11-13: SurfaceControl.getInternalDisplayToken()
        try {
            Class<?> sc = Class.forName("android.view.SurfaceControl");
            return (IBinder) sc.getMethod("getInternalDisplayToken").invoke(null);
        } catch (Throwable ignored) {}
        return null;
    }

    void setStayAwake(boolean enabled) {
        try {
            // 7 = BATTERY_PLUGGED_AC | USB | WIRELESS
            String val = enabled ? "7" : "0";
            Runtime.getRuntime().exec(new String[]{"settings", "put", "global", "stay_on_while_plugged_in", val});
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] setStayAwake failed: " + t.getMessage());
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
                int next = (current + 1) % 4;
                wm.getClass().getMethod("freezeRotation", int.class).invoke(wm, next);
            }
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] rotateDevice failed: " + t.getMessage());
        }
    }

    boolean setClipboardText(String text) {
        if (text == null) return false;
        try {
            Object clipboard = getBinderService("clipboard", "android.content.IClipboard$Stub");
            if (clipboard == null) return false;
            ClipData data = ClipData.newPlainText("gubcam", text);
            lastClipboardHash = ProtoCodec.fnv1a64(text);

            // Try common IClipboard.setPrimaryClip signatures across Android 11-15.
            for (Method m : clipboard.getClass().getMethods()) {
                if (!m.getName().equals("setPrimaryClip")) continue;
                Class<?>[] pt = m.getParameterTypes();
                try {
                    if (pt.length == 3) {
                        m.invoke(clipboard, data, SHELL_PKG, 0);
                        return true;
                    } else if (pt.length == 4) {
                        m.invoke(clipboard, data, SHELL_PKG, null, 0);
                        return true;
                    } else if (pt.length == 5) {
                        m.invoke(clipboard, data, SHELL_PKG, null, 0, 0);
                        return true;
                    }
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
                Class<?>[] pt = m.getParameterTypes();
                try {
                    if (pt.length == 2) {
                        clip = (ClipData) m.invoke(clipboard, SHELL_PKG, 0);
                        break;
                    } else if (pt.length == 3) {
                        clip = (ClipData) m.invoke(clipboard, SHELL_PKG, null, 0);
                        break;
                    } else if (pt.length == 4) {
                        clip = (ClipData) m.invoke(clipboard, SHELL_PKG, null, 0, 0);
                        break;
                    }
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

    void cleanup() {
        if (screenOffActive) {
            setScreenPowerMode(false);
        }
    }
}
