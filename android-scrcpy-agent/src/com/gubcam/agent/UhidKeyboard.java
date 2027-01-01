package com.gubcam.agent;

import android.system.ErrnoException;
import android.system.Os;
import android.system.OsConstants;

import java.io.FileDescriptor;
import java.io.IOException;
import java.nio.ByteBuffer;
import java.nio.ByteOrder;
import java.nio.charset.StandardCharsets;
import java.util.LinkedHashSet;

/**
 * Virtual USB Boot Keyboard registered directly via {@code /dev/uhid} (identical architecture
 * to {@code scrcpy --keyboard=uhid}).
 *
 * Allows typing Russian/Cyrillic, English, punctuation, and shortcuts with ZERO clipboard writes
 * and ZERO Android clipboard toast popups — Android's active physical/Gboard layout maps HID
 * scancodes directly into focused text fields.
 */
final class UhidKeyboard {
    private static final int UHID_DESTROY = 1;
    private static final int UHID_CREATE2 = 11;
    private static final int UHID_INPUT2 = 12;
    private static final int BUS_VIRTUAL = 0x06;
    private static final int UHID_CREATE2_SIZE = 4 + 128 + 64 + 64 + 2 + 2 + 4 + 4 + 4 + 4 + 4096; // 4376

    private static final int META_SHIFT_ON = 0x01;
    private static final int META_ALT_ON = 0x02;
    private static final int META_CTRL_ON = 0x1000;

    private static final byte[] KEYBOARD_REPORT_DESC = new byte[] {
        0x05, 0x01,        // Usage Page (Generic Desktop)
        0x09, 0x06,        // Usage (Keyboard)
        (byte) 0xA1, 0x01, // Collection (Application)
        0x05, 0x07,        //   Usage Page (Key Codes)
        0x19, (byte) 0xE0, //   Usage Minimum (224)
        0x29, (byte) 0xE7, //   Usage Maximum (231)
        0x15, 0x00,        //   Logical Minimum (0)
        0x25, 0x01,        //   Logical Maximum (1)
        0x75, 0x01,        //   Report Size (1)
        (byte) 0x95, 0x08, //   Report Count (8)
        (byte) 0x81, 0x02, //   Input (Data, Variable, Absolute) ; Modifier byte
        (byte) 0x95, 0x01, //   Report Count (1)
        0x75, 0x08,        //   Report Size (8)
        (byte) 0x81, 0x01, //   Input (Constant)                 ; Reserved byte
        (byte) 0x95, 0x05, //   Report Count (5)
        0x75, 0x01,        //   Report Size (1)
        0x05, 0x08,        //   Usage Page (LEDs)
        0x19, 0x01,        //   Usage Minimum (1)
        0x29, 0x05,        //   Usage Maximum (5)
        (byte) 0x91, 0x02, //   Output (Data, Variable, Absolute); LED report
        (byte) 0x95, 0x01, //   Report Count (1)
        0x75, 0x03,        //   Report Size (3)
        (byte) 0x91, 0x01, //   Output (Constant)                ; LED padding
        (byte) 0x95, 0x06, //   Report Count (6)
        0x75, 0x08,        //   Report Size (8)
        0x15, 0x00,        //   Logical Minimum (0)
        0x25, 0x65,        //   Logical Maximum (101)
        0x05, 0x07,        //   Usage Page (Key Codes)
        0x19, 0x00,        //   Usage Minimum (0)
        0x29, 0x65,        //   Usage Maximum (101)
        (byte) 0x81, 0x00, //   Input (Data, Array)              ; 6 keycodes
        (byte) 0xC0        // End Collection
    };

    private FileDescriptor fd;
    private volatile boolean closed = false;
    private final Thread readerThread;
    private final LinkedHashSet<Integer> pressedUsages = new LinkedHashSet<>();
    private int pressedModifiers = 0;

    private UhidKeyboard(FileDescriptor fd) {
        this.fd = fd;
        this.readerThread = new Thread(() -> {
            byte[] buf = new byte[4380];
            while (!closed) {
                try {
                    FileDescriptor cur = this.fd;
                    if (cur == null) break;
                    int n = Os.read(cur, buf, 0, buf.length);
                    if (n <= 0) break;
                } catch (ErrnoException e) {
                    if (e.errno == OsConstants.EINTR && !closed) continue;
                    break;
                } catch (Throwable ignored) {
                    break;
                }
            }
        }, "gubcam-uhid-reader");
        this.readerThread.setDaemon(true);
        this.readerThread.start();
    }

    static UhidKeyboard open() {
        FileDescriptor fd = null;
        try {
            fd = Os.open("/dev/uhid", OsConstants.O_RDWR, 0);
            ByteBuffer req = ByteBuffer.allocate(UHID_CREATE2_SIZE).order(ByteOrder.LITTLE_ENDIAN);
            req.putInt(0, UHID_CREATE2);
            byte[] nameBytes = "gubcam-keyboard".getBytes(StandardCharsets.US_ASCII);
            req.position(4);
            req.put(nameBytes, 0, Math.min(nameBytes.length, 127));
            byte[] physBytes = "gubcam-uhid-0".getBytes(StandardCharsets.US_ASCII);
            req.position(132);
            req.put(physBytes, 0, Math.min(physBytes.length, 63));
            byte[] uniqBytes = "gubcam-kbd-0".getBytes(StandardCharsets.US_ASCII);
            req.position(196);
            req.put(uniqBytes, 0, Math.min(uniqBytes.length, 63));
            req.putShort(260, (short) KEYBOARD_REPORT_DESC.length);
            req.putShort(262, (short) BUS_VIRTUAL);
            req.putInt(264, 0x18D1);
            req.putInt(268, 0x4EE0);
            req.putInt(272, 1);
            req.putInt(276, 0);
            req.position(280);
            req.put(KEYBOARD_REPORT_DESC);

            byte[] raw = req.array();
            writeFully(fd, raw, raw.length);
            System.out.println("[gubcam-agent] Virtual UHID keyboard ready (/dev/uhid)");
            return new UhidKeyboard(fd);
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] UHID keyboard unavailable: " + t.getMessage());
            if (fd != null) {
                try { Os.close(fd); } catch (Throwable ignored) {}
            }
            return null;
        }
    }

    synchronized boolean sendKey(int action, int androidKeyCode, int metaState) {
        if (closed || fd == null) return false;
        int modBit = mapAndroidModifierBit(androidKeyCode);
        if (modBit != 0) {
            if (action == 0) {
                pressedModifiers |= modBit;
            } else {
                pressedModifiers &= ~modBit;
            }
            // Do not re-assert the just-released modifier from a stale metaState.
            return writeCurrentReport(0);
        }

        // Synchronize tracked modifiers with incoming metaState so missed key-up events
        // (e.g. egui shortcuts or focus loss) never leave Ctrl/Shift/Alt stuck in /dev/uhid.
        if ((metaState & META_CTRL_ON) == 0) pressedModifiers &= ~0x11;
        if ((metaState & META_SHIFT_ON) == 0) pressedModifiers &= ~0x22;
        if ((metaState & META_ALT_ON) == 0) pressedModifiers &= ~0x44;

        int usage = mapAndroidKeyToHidUsage(androidKeyCode);
        if (usage == 0) return false;

        if (action == 0) {
            pressedUsages.add(usage);
        } else {
            pressedUsages.remove(usage);
        }
        return writeCurrentReport(metaState);
    }

    private boolean writeCurrentReport(int metaState) {
        int mods = pressedModifiers;
        if (metaState != 0) {
            if ((metaState & META_CTRL_ON) != 0 && (mods & 0x11) == 0) mods |= 0x01;
            if ((metaState & META_SHIFT_ON) != 0 && (mods & 0x22) == 0) mods |= 0x02;
            if ((metaState & META_ALT_ON) != 0 && (mods & 0x44) == 0) mods |= 0x04;
        }

        byte[] report = new byte[8];
        report[0] = (byte) mods;
        int idx = 2;
        for (int u : pressedUsages) {
            if (idx >= 8) break;
            report[idx++] = (byte) u;
        }
        return writeReport(report);
    }

    private static int mapAndroidModifierBit(int keyCode) {
        switch (keyCode) {
            case 113: return 0x01; // KEYCODE_CTRL_LEFT
            case 59:  return 0x02; // KEYCODE_SHIFT_LEFT
            case 57:  return 0x04; // KEYCODE_ALT_LEFT
            case 117: return 0x08; // KEYCODE_META_LEFT
            case 114: return 0x10; // KEYCODE_CTRL_RIGHT
            case 60:  return 0x20; // KEYCODE_SHIFT_RIGHT
            case 58:  return 0x40; // KEYCODE_ALT_RIGHT
            case 118: return 0x80; // KEYCODE_META_RIGHT
            default:  return 0;
        }
    }

    synchronized void close() {
        if (closed) return;
        closed = true;
        FileDescriptor cur = this.fd;
        this.fd = null;
        if (cur != null) {
            try {
                writeReportTo(cur, new byte[8]);
                ByteBuffer destroy = ByteBuffer.allocate(4).order(ByteOrder.LITTLE_ENDIAN);
                destroy.putInt(0, UHID_DESTROY);
                writeFully(cur, destroy.array(), 4);
            } catch (Throwable ignored) {}
            try { Os.close(cur); } catch (Throwable ignored) {}
        }
        readerThread.interrupt();
        pressedUsages.clear();
        pressedModifiers = 0;
    }

    private boolean writeReport(byte[] report) {
        FileDescriptor cur = this.fd;
        if (cur == null) return false;
        try {
            writeReportTo(cur, report);
            return true;
        } catch (Throwable t) {
            System.err.println("[gubcam-agent] UHID input write failed: " + t.getMessage());
            return false;
        }
    }

    private static void writeReportTo(FileDescriptor cur, byte[] report)
            throws ErrnoException, IOException {
        ByteBuffer pkt = ByteBuffer.allocate(14).order(ByteOrder.LITTLE_ENDIAN);
        pkt.putInt(0, UHID_INPUT2);
        pkt.putShort(4, (short) 8);
        pkt.position(6);
        pkt.put(report, 0, 8);
        writeFully(cur, pkt.array(), 14);
    }

    private static void writeFully(FileDescriptor cur, byte[] data, int len)
            throws ErrnoException, IOException {
        int off = 0;
        while (off < len) {
            int written = Os.write(cur, data, off, len - off);
            if (written <= 0) {
                throw new IOException("short write to /dev/uhid");
            }
            off += written;
        }
    }

    private static int mapAndroidKeyToHidUsage(int keyCode) {
        // A..Z -> 0x04..0x1D
        if (keyCode >= 29 && keyCode <= 54) {
            return 0x04 + (keyCode - 29);
        }
        // 1..9 -> 0x1E..0x26
        if (keyCode >= 8 && keyCode <= 16) {
            return 0x1E + (keyCode - 8);
        }
        // F1..F12 -> 0x3A..0x45
        if (keyCode >= 131 && keyCode <= 142) {
            return 0x3A + (keyCode - 131);
        }
        switch (keyCode) {
            case 7: return 0x27;   // KEYCODE_0
            case 66: return 0x28;  // KEYCODE_ENTER
            case 111: return 0x29; // KEYCODE_ESCAPE
            case 67: return 0x2A;  // KEYCODE_DEL (Backspace)
            case 61: return 0x2B;  // KEYCODE_TAB
            case 62: return 0x2C;  // KEYCODE_SPACE
            case 69: return 0x2D;  // KEYCODE_MINUS
            case 70: return 0x2E;  // KEYCODE_EQUALS
            case 71: return 0x2F;  // KEYCODE_LEFT_BRACKET
            case 72: return 0x30;  // KEYCODE_RIGHT_BRACKET
            case 73: return 0x31;  // KEYCODE_BACKSLASH
            case 74: return 0x33;  // KEYCODE_SEMICOLON
            case 75: return 0x34;  // KEYCODE_APOSTROPHE
            case 68: return 0x35;  // KEYCODE_GRAVE
            case 55: return 0x36;  // KEYCODE_COMMA
            case 56: return 0x37;  // KEYCODE_PERIOD
            case 76: return 0x38;  // KEYCODE_SLASH
            case 115: return 0x39; // KEYCODE_CAPS_LOCK
            case 124: return 0x49; // KEYCODE_INSERT
            case 122: return 0x4A; // KEYCODE_MOVE_HOME
            case 92: return 0x4B;  // KEYCODE_PAGE_UP
            case 112: return 0x4C; // KEYCODE_FORWARD_DEL
            case 123: return 0x4D; // KEYCODE_MOVE_END
            case 93: return 0x4E;  // KEYCODE_PAGE_DOWN
            case 22: return 0x4F;  // KEYCODE_DPAD_RIGHT
            case 21: return 0x50;  // KEYCODE_DPAD_LEFT
            case 20: return 0x51;  // KEYCODE_DPAD_DOWN
            case 19: return 0x52;  // KEYCODE_DPAD_UP
            default: return 0;
        }
    }
}
