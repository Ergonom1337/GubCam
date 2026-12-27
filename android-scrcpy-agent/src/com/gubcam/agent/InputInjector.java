package com.gubcam.agent;

import android.os.SystemClock;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;

import java.lang.reflect.Method;
import java.util.LinkedHashMap;
import java.util.Map;

/**
 * Native Android input injection using {@code InputManagerGlobal} (Android 14+) or
 * {@code InputManager.getInstance()} (Android 11-13) with {@code INJECT_INPUT_EVENT_MODE_ASYNC}.
 *
 * Supports:
 * - Single mouse / touch (`pointer_id = -1`) and simultaneous virtual second finger
 *   (`pointer_id = -2` for `Ctrl + drag` pinch-to-zoom).
 * - Scroll wheel (`ACTION_SCROLL`).
 * - Hardware keycodes with modifier flags.
 * - Arbitrary UTF-8 text (ASCII via {@link KeyCharacterMap#VIRTUAL_KEYBOARD}, Cyrillic/Unicode
 *   via {@code IClipboard} + {@link KeyEvent#KEYCODE_PASTE}).
 */
final class InputInjector {
    private static final int INJECT_INPUT_EVENT_MODE_ASYNC = 0;
    private static final int MAX_POINTERS = 10;

    private final ScreenEncoder encoder;
    private final DeviceController deviceController;
    private final Object inputManagerObj;
    private final Method injectMethod;
    private final UhidKeyboard uhidKeyboard;

    private static final class PointerState {
        final int localId;
        float x;
        float y;
        float pressure;

        PointerState(int localId, float x, float y, float pressure) {
            this.localId = localId;
            this.x = x;
            this.y = y;
            this.pressure = pressure;
        }
    }

    private final Map<Long, PointerState> pointers = new LinkedHashMap<>();
    private long lastTouchDownMs = 0;
    private int nextLocalId = 0;

    InputInjector(ScreenEncoder encoder, DeviceController deviceController) {
        this.encoder = encoder;
        this.deviceController = deviceController;

        Object im = null;
        Method method = null;
        // Android 14+ uses InputManagerGlobal.getInstance()
        try {
            Class<?> img = Class.forName("android.hardware.input.InputManagerGlobal");
            im = img.getMethod("getInstance").invoke(null);
            method = img.getMethod("injectInputEvent", InputEvent.class, int.class);
        } catch (Throwable ignored) {}

        // Android 11-13 fallback: InputManager.getInstance()
        if (im == null || method == null) {
            try {
                Class<?> imCls = Class.forName("android.hardware.input.InputManager");
                im = imCls.getMethod("getInstance").invoke(null);
                method = imCls.getMethod("injectInputEvent", InputEvent.class, int.class);
            } catch (Throwable t) {
                System.err.println("[gubcam-agent] InputManager unavailable: " + t.getMessage());
            }
        }
        this.inputManagerObj = im;
        this.injectMethod = method;
        this.uhidKeyboard = UhidKeyboard.open();
    }

    void close() {
        if (uhidKeyboard != null) {
            uhidKeyboard.close();
        }
    }

    private void inject(InputEvent event) {
        if (inputManagerObj == null || injectMethod == null) return;
        try {
            injectMethod.invoke(inputManagerObj, event, INJECT_INPUT_EVENT_MODE_ASYNC);
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] injectInputEvent failed: " + t.getMessage());
        }
    }

    void injectTouch(ProtoCodec.TouchPointerMsg msg) {
        if (msg == null) return;
        float x = clamp01(msg.normX) * Math.max(1, encoder.getDisplayWidth());
        float y = clamp01(msg.normY) * Math.max(1, encoder.getDisplayHeight());
        float pressure = msg.pressureQ16 / 65535.0f;
        long now = SystemClock.uptimeMillis();

        int motionAction;
        int pointerIndex = 0;

        switch (msg.action) {
            case 0: { // Down
                PointerState existing = pointers.get(msg.pointerId);
                if (existing == null) {
                    if (pointers.size() >= MAX_POINTERS) return;
                    existing = new PointerState(nextLocalId++ & 0x1F, x, y, pressure > 0 ? pressure : 1.0f);
                    pointers.put(msg.pointerId, existing);
                } else {
                    existing.x = x;
                    existing.y = y;
                    existing.pressure = pressure > 0 ? pressure : 1.0f;
                }
                if (pointers.size() == 1) {
                    lastTouchDownMs = now;
                    motionAction = MotionEvent.ACTION_DOWN;
                } else {
                    pointerIndex = indexOfPointer(msg.pointerId);
                    motionAction = MotionEvent.ACTION_POINTER_DOWN
                            | (pointerIndex << MotionEvent.ACTION_POINTER_INDEX_SHIFT);
                }
                break;
            }
            case 2: { // Move
                PointerState ps = pointers.get(msg.pointerId);
                if (ps == null) return;
                ps.x = x;
                ps.y = y;
                ps.pressure = pressure > 0 ? pressure : 1.0f;
                motionAction = MotionEvent.ACTION_MOVE;
                break;
            }
            case 1: { // Up
                PointerState ps = pointers.get(msg.pointerId);
                if (ps == null) return;
                ps.x = x;
                ps.y = y;
                ps.pressure = 0.0f;
                pointerIndex = indexOfPointer(msg.pointerId);
                if (pointers.size() == 1) {
                    motionAction = MotionEvent.ACTION_UP;
                } else {
                    motionAction = MotionEvent.ACTION_POINTER_UP
                            | (pointerIndex << MotionEvent.ACTION_POINTER_INDEX_SHIFT);
                }
                break;
            }
            case 3: { // Cancel
                if (pointers.isEmpty()) return;
                motionAction = MotionEvent.ACTION_CANCEL;
                break;
            }
            default:
                return;
        }

        int count = pointers.size();
        MotionEvent.PointerProperties[] props = new MotionEvent.PointerProperties[count];
        MotionEvent.PointerCoords[] coords = new MotionEvent.PointerCoords[count];
        int i = 0;
        for (PointerState st : pointers.values()) {
            MotionEvent.PointerProperties p = new MotionEvent.PointerProperties();
            p.id = st.localId;
            p.toolType = MotionEvent.TOOL_TYPE_FINGER;
            props[i] = p;

            MotionEvent.PointerCoords c = new MotionEvent.PointerCoords();
            c.x = st.x;
            c.y = st.y;
            c.pressure = st.pressure;
            c.size = 1.0f;
            coords[i] = c;
            i++;
        }

        MotionEvent ev = MotionEvent.obtain(
                lastTouchDownMs, now, motionAction, count, props, coords,
                0, 0, 1.0f, 1.0f, 0, 0, InputDevice.SOURCE_TOUCHSCREEN, 0);
        try {
            inject(ev);
        } finally {
            ev.recycle();
        }

        if (msg.action == 1) {
            pointers.remove(msg.pointerId);
        } else if (msg.action == 3) {
            pointers.clear();
        }
    }

    void injectScroll(ProtoCodec.ScrollMsg msg) {
        if (msg == null) return;
        float x = clamp01(msg.normX) * Math.max(1, encoder.getDisplayWidth());
        float y = clamp01(msg.normY) * Math.max(1, encoder.getDisplayHeight());
        long now = SystemClock.uptimeMillis();

        MotionEvent.PointerProperties p = new MotionEvent.PointerProperties();
        p.id = 0;
        p.toolType = MotionEvent.TOOL_TYPE_MOUSE;
        MotionEvent.PointerCoords c = new MotionEvent.PointerCoords();
        c.x = x;
        c.y = y;
        c.setAxisValue(MotionEvent.AXIS_HSCROLL, msg.hscroll);
        c.setAxisValue(MotionEvent.AXIS_VSCROLL, msg.vscroll);

        MotionEvent ev = MotionEvent.obtain(
                now, now, MotionEvent.ACTION_SCROLL, 1,
                new MotionEvent.PointerProperties[]{p},
                new MotionEvent.PointerCoords[]{c},
                0, msg.buttons, 1.0f, 1.0f, 0, 0, InputDevice.SOURCE_MOUSE, 0);
        try {
            inject(ev);
        } finally {
            ev.recycle();
        }
    }

    void injectKeyCode(ProtoCodec.KeyCodeMsg msg) {
        if (msg == null) return;
        // Detect Windows-habit Alt+Shift to switch Android keyboard layout cleanly.
        // Ctrl+Space passes straight through UHID naturally so Android toggles once without double-toggling.
        if (msg.action == 0) {
            boolean isAltWithShift = (msg.androidKeyCode == 57 || msg.androidKeyCode == 58)
                    && (msg.metaState & 0x01) != 0;
            boolean isShiftWithAlt = (msg.androidKeyCode == 59 || msg.androidKeyCode == 60)
                    && (msg.metaState & 0x02) != 0;
            if (isAltWithShift || isShiftWithAlt) {
                if (uhidKeyboard != null) {
                    uhidKeyboard.sendKey(msg.action, msg.androidKeyCode, msg.metaState);
                }
                injectKeyTap(KeyEvent.KEYCODE_LANGUAGE_SWITCH);
                return;
            }
        }
        if (uhidKeyboard != null && uhidKeyboard.sendKey(msg.action, msg.androidKeyCode, msg.metaState)) {
            return;
        }
        int action = (msg.action == 0) ? KeyEvent.ACTION_DOWN : KeyEvent.ACTION_UP;
        long now = SystemClock.uptimeMillis();
        KeyEvent ev = new KeyEvent(now, now, action, msg.androidKeyCode, msg.repeat,
                msg.metaState, KeyCharacterMap.VIRTUAL_KEYBOARD, 0, msg.flags,
                InputDevice.SOURCE_KEYBOARD);
        inject(ev);
    }

    void injectKeyTap(int keyCode) {
        long now = SystemClock.uptimeMillis();
        inject(new KeyEvent(now, now, KeyEvent.ACTION_DOWN, keyCode, 0, 0,
                KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD));
        inject(new KeyEvent(now, now, KeyEvent.ACTION_UP, keyCode, 0, 0,
                KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD));
    }

    void injectText(String text) {
        if (text == null || text.isEmpty()) return;
        boolean allAscii = true;
        for (int i = 0; i < text.length(); i++) {
            if (text.charAt(i) > 0x7F) {
                allAscii = false;
                break;
            }
        }

        if (allAscii) {
            KeyCharacterMap kcm = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD);
            KeyEvent[] events = kcm.getEvents(text.toCharArray());
            if (events != null) {
                for (KeyEvent ev : events) {
                    inject(ev);
                }
                return;
            }
        }

        // Cyrillic / Unicode / emoji: inject ACTION_MULTIPLE KeyEvent directly so the Android
        // clipboard is never overwritten and no clipboard toast popup is triggered.
        long now = SystemClock.uptimeMillis();
        KeyEvent multi = new KeyEvent(now, text, KeyCharacterMap.VIRTUAL_KEYBOARD, 0);
        inject(multi);
    }

    private int indexOfPointer(long pointerId) {
        int i = 0;
        for (Long id : pointers.keySet()) {
            if (id == pointerId) return i;
            i++;
        }
        return 0;
    }

    private static float clamp01(float v) {
        if (v < 0.0f) return 0.0f;
        if (v > 1.0f) return 1.0f;
        return v;
    }
}
