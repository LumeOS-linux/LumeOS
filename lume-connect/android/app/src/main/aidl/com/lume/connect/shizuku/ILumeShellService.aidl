package com.lume.connect.shizuku;

import com.lume.connect.shizuku.ILumeClipboardCallback;

interface ILumeShellService {
    void destroy() = 16777114;

    String exec(String command) = 1;
    int getUid() = 2;

    // Clipboard (uid=2000 com.android.shell READ_CLIPBOARD_IN_BACKGROUND)
    boolean startClipboardMonitor(ILumeClipboardCallback callback) = 3;
    void stopClipboardMonitor() = 4;
    boolean setClipboardText(String text, boolean secret) = 5;
    // 6 was byte[] readContentUri(String): an image over binder breaks its ~1 MB buffer.
    // The bytes of a content URI (an image the user copied), read at uid 2000, through a pipe.
    ParcelFileDescriptor openContentUri(String uriString) = 10;

    // Bluetooth (uid=2000 BLUETOOTH_PRIVILEGED - Buds 3 Pro switching)
    String btListJson() = 7;
    String btOpJson(String op, String mac, int waitMs, int rounds, int strongMs, boolean hold) = 8;

    // Instant Phone Status (replaces 2.5s phone-status.py SSH polling)
    String readPhoneStatusJson() = 9;

    // Universal Control: a `hid -` (AOSP) of this uid, which may open /dev/uhid. What is written
    // to the pipe is its input; its device lives until the pipe closes.
    ParcelFileDescriptor openHid() = 11;

    // A command with an end to its time; its output and how it ended, through a pipe (ShellPipe).
    ParcelFileDescriptor execPiped(String command, long timeoutMs) = 12;
}
