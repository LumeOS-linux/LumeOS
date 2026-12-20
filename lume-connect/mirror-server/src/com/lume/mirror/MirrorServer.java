package com.lume.mirror;

import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.os.Bundle;
import android.os.IBinder;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;

import java.io.BufferedInputStream;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.IOException;
import java.io.InputStream;
import java.io.OutputStream;
import java.lang.reflect.Method;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.URI;
import java.nio.ByteBuffer;
import java.nio.charset.StandardCharsets;
import java.security.SecureRandom;
import java.util.Arrays;
import java.util.Base64;
import java.util.concurrent.atomic.AtomicBoolean;
import java.util.concurrent.atomic.AtomicInteger;
import javax.net.ssl.SSLSocketFactory;

/**
 * Native, zero-dependency Android screen mirror & input server for LumeOS.
 *
 * Launched over ADB via:
 *   CLASSPATH=/data/local/tmp/lume-mirror-server.dex app_process / com.lume.mirror.MirrorServer \
 *       socket=lume_mirror_<id> codec=h265 max_size=1600 max_fps=60 bitrate=24000000
 *
 * Wire protocol (100% LumeOS-owned):
 * - Video socket (connection 1):
 *   16-byte header: "LMV1" (4B) | codec ("h265"/"h264", 4B) | width (u32 BE) | height (u32 BE)
 *   Followed by frames: flags_pts (u64 BE: bit63=CONFIG, bit62=KEYFRAME, bits0..61=pts_us) | size (u32 BE) | payload
 * - Control socket (connection 2):
 *   type=0  KEY    (14B): [0, action(u8), keycode(u32 BE), repeat(u32 BE), metastate(u32 BE)]
 *   type=2  TOUCH  (32B): [2, action(u8), pointerId(u64 BE), x(i32 BE), y(i32 BE), w(u16 BE), h(u16 BE), pressure(u16 BE), actionBtn(u32 BE), buttons(u32 BE)]
 *   type=3  SCROLL (21B): [3, x(i32 BE), y(i32 BE), w(u16 BE), h(u16 BE), hscroll(i16 BE), vscroll(i16 BE), buttons(i32 BE)]
 *   type=10 POWER  ( 2B): [10, on(u8: 0|1)]
 */
public final class MirrorServer {
    private static final int MAX_POINTERS = 10;
    private static final long FLAG_CONFIG = 1L << 63;
    private static final long FLAG_KEYFRAME = 1L << 62;
    private static final long PTS_MASK = (1L << 62) - 1L;

    // Live logical Android display dimensions (updated automatically on rotation).
    private static final AtomicInteger sDisplayW = new AtomicInteger(1080);
    private static final AtomicInteger sDisplayH = new AtomicInteger(1920);
    private static final AtomicBoolean sRunning = new AtomicBoolean(true);

    // Cached reflection handles for zero-overhead runtime calls.
    private static Object sDisplayManagerService;
    private static Method sGetDisplayInfo;
    private static Object sInputManager;
    private static Method sInjectInputEvent;

    public static void main(String[] args) {
        String socketName = null;
        String tcpAddr = null;
        String relayUrl = null;
        String relaySession = null;
        int listenPort = -1;
        String authToken = System.getenv("LUME_MIRROR_TOKEN");
        String codec = "h265";
        int maxSize = 1600;
        int maxFps = 60;
        int bitrate = 24_000_000;

        for (String arg : args) {
            int eq = arg.indexOf('=');
            if (eq <= 0) continue;
            String k = arg.substring(0, eq);
            String v = arg.substring(eq + 1);
            switch (k) {
                case "socket":
                    socketName = v;
                    break;
                case "tcp":
                    tcpAddr = v;
                    break;
                case "relay":
                    relayUrl = v;
                    break;
                case "session":
                    relaySession = v;
                    break;
                case "listen":
                    listenPort = Integer.parseInt(v);
                    break;
                case "auth":
                    authToken = v;
                    break;
                case "codec":
                    codec = v;
                    break;
                case "max_size":
                    maxSize = Integer.parseInt(v);
                    break;
                case "max_fps":
                    maxFps = Integer.parseInt(v);
                    break;
                case "bitrate":
                    bitrate = Integer.parseInt(v);
                    break;
                default:
                    break;
            }
        }

        if ((socketName == null || socketName.isEmpty())
                && (tcpAddr == null || tcpAddr.isEmpty())
                && (relayUrl == null || relayUrl.isEmpty())
                && listenPort < 0) {
            System.err.println("lume-mirror-server: missing socket=<name>, tcp=<host:port>, listen=<port>, or relay=<ws-url>");
            System.exit(2);
        }

        try {
            initSystemServices();

            int[] dims = queryDisplaySize();
            sDisplayW.set(dims[0]);
            sDisplayH.set(dims[1]);
            int[] encDims = computeScaledSize(dims[0], dims[1], maxSize);

            final OutputStream videoOut;
            final InputStream ctrlIn;
            final AutoCloseable videoClose;
            final AutoCloseable ctrlClose;

            if (relayUrl != null && !relayUrl.isEmpty()) {
                if (relaySession == null || relaySession.isEmpty() || authToken == null || authToken.isEmpty()) {
                    throw new IllegalArgumentException("relay mode requires session=<id> and LUME_MIRROR_TOKEN");
                }
                RelayWsClient ws = RelayWsClient.connect(relayUrl, authToken, relaySession);
                videoOut = ws.binaryOutputStream();
                ctrlIn = ws.binaryInputStream();
                videoClose = ws;
                ctrlClose = () -> {};
            } else if (listenPort >= 0) {
                try (ServerSocket srv = new ServerSocket(listenPort)) {
                    srv.setSoTimeout(8000);
                    System.out.println("LUME_LISTEN=" + srv.getLocalPort());
                    System.out.flush();
                    Socket vs = acceptAuthedTcp(srv, authToken);
                    Socket cs = acceptAuthedTcp(srv, authToken);
                    videoOut = vs.getOutputStream();
                    ctrlIn = cs.getInputStream();
                    videoClose = vs;
                    ctrlClose = cs;
                }
            } else if (tcpAddr != null && !tcpAddr.isEmpty()) {
                int colon = tcpAddr.lastIndexOf(':');
                String host = tcpAddr.substring(0, colon);
                int port = Integer.parseInt(tcpAddr.substring(colon + 1));
                Socket vs = connectTcp(host, port, authToken);
                Socket cs = connectTcp(host, port, authToken);
                videoOut = vs.getOutputStream();
                ctrlIn = cs.getInputStream();
                videoClose = vs;
                ctrlClose = cs;
            } else {
                LocalSocket vs = connectLocalSocket(socketName);
                LocalSocket cs = connectLocalSocket(socketName);
                videoOut = vs.getOutputStream();
                ctrlIn = cs.getInputStream();
                videoClose = vs;
                ctrlClose = cs;
            }

            // Start control input thread at maximum priority for <1 ms input dispatch.
            Thread ctrlThread = new Thread(() -> runControlLoop(ctrlIn), "lume-mirror-ctrl");
            ctrlThread.setPriority(Thread.MAX_PRIORITY);
            ctrlThread.setDaemon(true);
            ctrlThread.start();

            // Write 16-byte Lume Mirror v1 video header.
            boolean isHevc = "h265".equalsIgnoreCase(codec) || "hevc".equalsIgnoreCase(codec);
            String codecTag = isHevc ? "h265" : "h264";
            byte[] header = new byte[16];
            header[0] = 'L';
            header[1] = 'M';
            header[2] = 'V';
            header[3] = '1';
            header[4] = (byte) codecTag.charAt(0);
            header[5] = (byte) codecTag.charAt(1);
            header[6] = (byte) codecTag.charAt(2);
            header[7] = (byte) codecTag.charAt(3);
            putIntBE(header, 8, encDims[0]);
            putIntBE(header, 12, encDims[1]);
            videoOut.write(header);
            videoOut.flush();

            // Stream loop: automatically restarts encoder + virtual display if device rotates.
            String mime = isHevc ? MediaFormat.MIMETYPE_VIDEO_HEVC : MediaFormat.MIMETYPE_VIDEO_AVC;
            boolean isRelay = relayUrl != null && !relayUrl.isEmpty();
            boolean isWireless = isRelay || listenPort >= 0 || (tcpAddr != null && !tcpAddr.isEmpty());
            runVideoLoop(videoOut, mime, maxSize, maxFps, bitrate, isWireless, isRelay);

            sRunning.set(false);
            try { videoClose.close(); } catch (Exception ignored) {}
            try { ctrlClose.close(); } catch (Exception ignored) {}
        } catch (Throwable t) {
            System.err.println("lume-mirror-server fatal: " + t);
            t.printStackTrace(System.err);
            System.exit(1);
        }
    }

    private static LocalSocket connectLocalSocket(String name) throws IOException {
        LocalSocket sock = new LocalSocket();
        sock.connect(new LocalSocketAddress(name, LocalSocketAddress.Namespace.ABSTRACT));
        return sock;
    }

    private static Socket acceptAuthedTcp(ServerSocket srv, String authToken) throws IOException {
        byte[] expected = (authToken != null && !authToken.isEmpty())
                ? authToken.getBytes(StandardCharsets.US_ASCII)
                : null;
        while (true) {
            Socket sock = srv.accept();
            sock.setTcpNoDelay(true);
            // Cap Wi-Fi LAN TCP send buffer to 96 KB so radio jitter triggers fast ABR
            // instead of queueing hundreds of ms of stale frames in the kernel!
            try { sock.setSendBufferSize(98304); } catch (Throwable ignored) {}
            try { sock.setTrafficClass(0x90); } catch (Throwable ignored) {}
            if (expected == null) {
                return sock;
            }
            sock.setSoTimeout(2000);
            byte[] got = new byte[expected.length];
            try {
                new DataInputStream(sock.getInputStream()).readFully(got);
            } catch (IOException e) {
                try { sock.close(); } catch (IOException ignored) {}
                continue;
            }
            if (Arrays.equals(got, expected)) {
                sock.setSoTimeout(0);
                return sock;
            }
            try { sock.close(); } catch (IOException ignored) {}
        }
    }

    private static Socket connectTcp(String host, int port, String authToken) throws IOException {
        Socket sock = new Socket();
        sock.connect(new InetSocketAddress(host, port), 5000);
        sock.setTcpNoDelay(true);
        // DSCP CS4 / EF-like low-delay TOS for Wi-Fi WMM priority queue (reduces power-save spikes).
        try { sock.setTrafficClass(0x90); } catch (Throwable ignored) {}
        if (authToken != null && !authToken.isEmpty()) {
            OutputStream out = sock.getOutputStream();
            out.write(authToken.getBytes(StandardCharsets.US_ASCII));
            out.flush();
        }
        return sock;
    }

    private static void initSystemServices() throws Exception {
        Class<?> smClass = Class.forName("android.os.ServiceManager");
        Method getService = smClass.getDeclaredMethod("getService", String.class);

        // Display service (IDisplayManager)
        IBinder dispBinder = (IBinder) getService.invoke(null, "display");
        Class<?> idmStub = Class.forName("android.hardware.display.IDisplayManager$Stub");
        sDisplayManagerService = idmStub.getMethod("asInterface", IBinder.class).invoke(null, dispBinder);
        sGetDisplayInfo = sDisplayManagerService.getClass().getMethod("getDisplayInfo", int.class);

        // Input service (InputManagerGlobal on API 34+, fallback InputManager on older APIs)
        try {
            Class<?> imgClass = Class.forName("android.hardware.input.InputManagerGlobal");
            sInputManager = imgClass.getMethod("getInstance").invoke(null);
            sInjectInputEvent = imgClass.getMethod("injectInputEvent", InputEvent.class, int.class);
        } catch (Throwable t) {
            Class<?> imClass = Class.forName("android.hardware.input.InputManager");
            sInputManager = imClass.getMethod("getInstance").invoke(null);
            sInjectInputEvent = imClass.getMethod("injectInputEvent", InputEvent.class, int.class);
        }
    }

    private static int[] queryDisplaySize() {
        try {
            Object info = sGetDisplayInfo.invoke(sDisplayManagerService, 0);
            if (info != null) {
                int w = info.getClass().getField("logicalWidth").getInt(info);
                int h = info.getClass().getField("logicalHeight").getInt(info);
                if (w > 0 && h > 0) {
                    return new int[] { w, h };
                }
            }
        } catch (Throwable t) {
            System.err.println("lume-mirror-server: queryDisplaySize failed: " + t);
        }
        return new int[] { 1080, 1920 };
    }

    private static int[] computeScaledSize(int srcW, int srcH, int maxSize) {
        int w = srcW;
        int h = srcH;
        if (maxSize > 0) {
            int maxDim = Math.max(w, h);
            if (maxDim > maxSize) {
                double scale = (double) maxSize / (double) maxDim;
                w = (int) Math.round(w * scale);
                h = (int) Math.round(h * scale);
            }
        }
        // Round down to multiple of 8 (required by Qualcomm/Exynos/MTK hardware encoders).
        w = Math.max(160, w & ~7);
        h = Math.max(160, h & ~7);
        return new int[] { w, h };
    }

    private static VirtualDisplay createMirrorDisplay(int w, int h, Surface surface) throws Exception {
        Method m = DisplayManager.class.getMethod(
                "createVirtualDisplay",
                String.class, int.class, int.class, int.class, Surface.class
        );
        return (VirtualDisplay) m.invoke(null, "lume-mirror", w, h, 0, surface);
    }

    private static void runVideoLoop(
            OutputStream out,
            String mime,
            int maxSize,
            int maxFps,
            int targetBitrate,
            boolean isWireless,
            boolean isRelay
    ) throws Exception {
        byte[] packetBuf = new byte[256 * 1024];
        MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
        int curBitrate = targetBitrate;
        int minBitrate = isRelay
                ? Math.max(1_500_000, targetBitrate / 4)
                : Math.max(3_000_000, targetBitrate / 4);
        long dropThresholdMs = isRelay ? 22L : 14L;

        while (sRunning.get()) {
            int[] dispDims = queryDisplaySize();
            int curDispW = dispDims[0];
            int curDispH = dispDims[1];
            sDisplayW.set(curDispW);
            sDisplayH.set(curDispH);
            int[] encDims = computeScaledSize(curDispW, curDispH, maxSize);
            int encW = encDims[0];
            int encH = encDims[1];

            MediaCodec codec = null;
            Surface inputSurface = null;
            VirtualDisplay vd = null;
            try {
                codec = MediaCodec.createEncoderByType(mime);
                MediaFormat fmt = MediaFormat.createVideoFormat(mime, encW, encH);
                fmt.setInteger(MediaFormat.KEY_BIT_RATE, curBitrate);
                fmt.setInteger(MediaFormat.KEY_FRAME_RATE, maxFps);
                fmt.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, isWireless ? 4 : 10);
                fmt.setInteger(
                        MediaFormat.KEY_COLOR_FORMAT,
                        MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface
                );
                if (isWireless) {
                    // CBR prevents giant VBR keyframe/scroll bursts from bloating Wi-Fi/4G TCP queues!
                    fmt.setInteger(
                            MediaFormat.KEY_BITRATE_MODE,
                            MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR
                    );
                }
                if (maxFps > 0) {
                    fmt.setFloat("max-fps-to-encoder", (float) maxFps);
                }
                codec.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
                inputSurface = codec.createInputSurface();
                codec.start();
                vd = createMirrorDisplay(encW, encH, inputSurface);

                long lastRotCheckNs = System.nanoTime();
                long lastAbrChangeNs = System.nanoTime();
                int fastWritesStreak = 0;

                while (sRunning.get()) {
                    int outIdx = codec.dequeueOutputBuffer(info, 50_000L);
                    if (outIdx >= 0) {
                        try {
                            if (info.size > 0) {
                                ByteBuffer bb = codec.getOutputBuffer(outIdx);
                                if (bb != null) {
                                    bb.position(info.offset);
                                    bb.limit(info.offset + info.size);

                                    int totalLen = 12 + info.size;
                                    if (packetBuf.length < totalLen) {
                                        packetBuf = new byte[Math.max(totalLen, packetBuf.length * 2)];
                                    }

                                    long flagsPts = info.presentationTimeUs & PTS_MASK;
                                    if ((info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0) {
                                        flagsPts |= FLAG_CONFIG;
                                    }
                                    if ((info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0) {
                                        flagsPts |= FLAG_KEYFRAME;
                                    }
                                    putLongBE(packetBuf, 0, flagsPts);
                                    putIntBE(packetBuf, 8, info.size);
                                    bb.get(packetBuf, 12, info.size);

                                    long tWrite0 = System.nanoTime();
                                    out.write(packetBuf, 0, totalLen);
                                    long writeMs = (System.nanoTime() - tWrite0) / 1_000_000L;

                                    // Live Adaptive Bitrate (ABR) for ALL wireless transports (Wi-Fi LAN & 4G):
                                    // If TCP send buffer exerts backpressure, drop bitrate immediately so
                                    // wireless never builds up queue/lag; gently recover when clear!
                                    if (isWireless) {
                                        long nowAbr = System.nanoTime();
                                        if (writeMs >= dropThresholdMs && curBitrate > minBitrate
                                                && (nowAbr - lastAbrChangeNs) >= 400_000_000L) {
                                            curBitrate = Math.max(minBitrate, (int) (curBitrate * 0.72));
                                            Bundle b = new Bundle();
                                            b.putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, curBitrate);
                                            codec.setParameters(b);
                                            lastAbrChangeNs = nowAbr;
                                            fastWritesStreak = 0;
                                        } else if (writeMs <= 5) {
                                            fastWritesStreak++;
                                            if (fastWritesStreak >= 75 && curBitrate < targetBitrate
                                                    && (nowAbr - lastAbrChangeNs) >= 1_500_000_000L) {
                                                curBitrate = Math.min(targetBitrate, (int) (curBitrate * 1.12));
                                                Bundle b = new Bundle();
                                                b.putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, curBitrate);
                                                codec.setParameters(b);
                                                lastAbrChangeNs = nowAbr;
                                                fastWritesStreak = 0;
                                            }
                                        } else {
                                            fastWritesStreak = 0;
                                        }
                                    }
                                }
                            }
                        } finally {
                            codec.releaseOutputBuffer(outIdx, false);
                        }
                    }

                    // Check for display rotation every 250 ms without blocking frame pumping.
                    long nowNs = System.nanoTime();
                    if (nowNs - lastRotCheckNs >= 250_000_000L) {
                        lastRotCheckNs = nowNs;
                        int[] nextDims = queryDisplaySize();
                        if (nextDims[0] != curDispW || nextDims[1] != curDispH) {
                            break; // Recreate VirtualDisplay + MediaCodec in new orientation!
                        }
                    }
                }
            } catch (IOException io) {
                // Host closed the mirror window cleanly.
                sRunning.set(false);
                break;
            } finally {
                if (vd != null) {
                    try { vd.release(); } catch (Throwable ignored) {}
                }
                if (codec != null) {
                    try { codec.stop(); } catch (Throwable ignored) {}
                    try { codec.release(); } catch (Throwable ignored) {}
                }
                if (inputSurface != null) {
                    try { inputSurface.release(); } catch (Throwable ignored) {}
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // Input Control Loop (Multi-touch, Scroll, Keyboard, Display Power)
    // -------------------------------------------------------------------------

    private static final class PointerSlot {
        long id;
        float x;
        float y;
        float pressure;
        boolean active;
    }

    private static void runControlLoop(InputStream rawIn) {
        PointerSlot[] slots = new PointerSlot[MAX_POINTERS];
        for (int i = 0; i < MAX_POINTERS; i++) {
            slots[i] = new PointerSlot();
        }
        MotionEvent.PointerProperties[] props = new MotionEvent.PointerProperties[MAX_POINTERS];
        MotionEvent.PointerCoords[] coords = new MotionEvent.PointerCoords[MAX_POINTERS];
        for (int i = 0; i < MAX_POINTERS; i++) {
            props[i] = new MotionEvent.PointerProperties();
            coords[i] = new MotionEvent.PointerCoords();
        }
        long touchDownTime = 0;

        try (DataInputStream in = new DataInputStream(new BufferedInputStream(rawIn, 4096))) {
            while (sRunning.get()) {
                int type = in.read();
                if (type < 0) break;

                switch (type) {
                    case 0: {
                        // KEY: action(u8), keycode(u32), repeat(u32), metastate(u32)
                        int action = in.readUnsignedByte();
                        int keyCode = in.readInt();
                        int repeat = in.readInt();
                        int meta = in.readInt();
                        long now = SystemClock.uptimeMillis();
                        KeyEvent ev = new KeyEvent(
                                now, now,
                                action == 0 ? KeyEvent.ACTION_DOWN : KeyEvent.ACTION_UP,
                                keyCode, repeat, meta,
                                KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0,
                                InputDevice.SOURCE_KEYBOARD
                        );
                        injectEvent(ev);
                        break;
                    }
                    case 2: {
                        // TOUCH: action(u8), pointerId(u64), x(i32), y(i32), w(u16), h(u16),
                        //        pressure(u16), actionBtn(u32), buttons(u32)
                        int action = in.readUnsignedByte();
                        long pointerId = in.readLong();
                        int rawX = in.readInt();
                        int rawY = in.readInt();
                        int srcW = Math.max(1, in.readUnsignedShort());
                        int srcH = Math.max(1, in.readUnsignedShort());
                        int rawPressure = in.readUnsignedShort();
                        in.readInt(); // actionButton (reserved)
                        int buttons = in.readInt();

                        float dx = (float) rawX * (float) sDisplayW.get() / (float) srcW;
                        float dy = (float) rawY * (float) sDisplayH.get() / (float) srcH;
                        float pressure = Math.min(1.0f, rawPressure / 65535.0f);

                        touchDownTime = handleTouch(
                                slots, props, coords, touchDownTime,
                                action, pointerId, dx, dy, pressure, buttons
                        );
                        break;
                    }
                    case 3: {
                        // SCROLL: x(i32), y(i32), w(u16), h(u16), hscroll(i16), vscroll(i16), buttons(i32)
                        int rawX = in.readInt();
                        int rawY = in.readInt();
                        int srcW = Math.max(1, in.readUnsignedShort());
                        int srcH = Math.max(1, in.readUnsignedShort());
                        float hs = in.readShort() / 32767.0f * 16.0f;
                        float vs = in.readShort() / 32767.0f * 16.0f;
                        int buttons = in.readInt();

                        float dx = (float) rawX * (float) sDisplayW.get() / (float) srcW;
                        float dy = (float) rawY * (float) sDisplayH.get() / (float) srcH;

                        MotionEvent.PointerProperties[] sp = new MotionEvent.PointerProperties[] { props[0] };
                        MotionEvent.PointerCoords[] sc = new MotionEvent.PointerCoords[] { coords[0] };
                        sp[0].clear();
                        sp[0].id = 0;
                        sp[0].toolType = MotionEvent.TOOL_TYPE_MOUSE;
                        sc[0].clear();
                        sc[0].x = dx;
                        sc[0].y = dy;
                        sc[0].setAxisValue(MotionEvent.AXIS_HSCROLL, hs);
                        sc[0].setAxisValue(MotionEvent.AXIS_VSCROLL, vs);
                        long now = SystemClock.uptimeMillis();
                        MotionEvent ev = MotionEvent.obtain(
                                now, now, MotionEvent.ACTION_SCROLL,
                                1, sp, sc, 0, buttons, 1.0f, 1.0f, 0, 0,
                                InputDevice.SOURCE_MOUSE, 0
                        );
                        injectEvent(ev);
                        ev.recycle();
                        break;
                    }
                    case 10: {
                        // DISPLAY_POWER: on(u8)
                        boolean on = in.readUnsignedByte() != 0;
                        setDisplayPower(on);
                        break;
                    }
                    default:
                        System.err.println("lume-mirror-server: unknown control msg type=" + type);
                        return;
                }
            }
        } catch (EOFException ignored) {
            sRunning.set(false);
        } catch (Throwable t) {
            if (sRunning.get()) {
                System.err.println("lume-mirror-server control error: " + t);
            }
            sRunning.set(false);
        }
    }

    private static long handleTouch(
            PointerSlot[] slots,
            MotionEvent.PointerProperties[] props,
            MotionEvent.PointerCoords[] coords,
            long downTime,
            int action,
            long pointerId,
            float x,
            float y,
            float pressure,
            int buttons
    ) {
        int slotIdx = -1;
        for (int i = 0; i < MAX_POINTERS; i++) {
            if (slots[i].active && slots[i].id == pointerId) {
                slotIdx = i;
                break;
            }
        }
        if (slotIdx < 0) {
            if (action != 0) {
                return downTime; // Ignore stray MOVE/UP for inactive pointer
            }
            for (int i = 0; i < MAX_POINTERS; i++) {
                if (!slots[i].active) {
                    slotIdx = i;
                    break;
                }
            }
            if (slotIdx < 0) return downTime;
            slots[slotIdx].active = true;
            slots[slotIdx].id = pointerId;
        }
        slots[slotIdx].x = x;
        slots[slotIdx].y = y;
        slots[slotIdx].pressure = pressure;

        // Pack all active pointers into contiguous arrays for MotionEvent.obtain.
        int count = 0;
        int actionIndex = 0;
        for (int i = 0; i < MAX_POINTERS; i++) {
            if (slots[i].active) {
                if (i == slotIdx) actionIndex = count;
                props[count].clear();
                props[count].id = i;
                props[count].toolType = MotionEvent.TOOL_TYPE_FINGER;
                coords[count].clear();
                coords[count].x = slots[i].x;
                coords[count].y = slots[i].y;
                coords[count].pressure = slots[i].pressure;
                coords[count].size = 1.0f;
                count++;
            }
        }
        if (count == 0) return downTime;

        long now = SystemClock.uptimeMillis();
        int androidAction;
        if (action == 0) { // DOWN
            if (count == 1) {
                downTime = now;
                androidAction = MotionEvent.ACTION_DOWN;
            } else {
                androidAction = MotionEvent.ACTION_POINTER_DOWN
                        | (actionIndex << MotionEvent.ACTION_POINTER_INDEX_SHIFT);
            }
        } else if (action == 1) { // UP
            if (count == 1) {
                androidAction = MotionEvent.ACTION_UP;
            } else {
                androidAction = MotionEvent.ACTION_POINTER_UP
                        | (actionIndex << MotionEvent.ACTION_POINTER_INDEX_SHIFT);
            }
        } else if (action == 3) { // CANCEL
            androidAction = MotionEvent.ACTION_CANCEL;
        } else { // MOVE
            androidAction = MotionEvent.ACTION_MOVE;
        }

        MotionEvent ev = MotionEvent.obtain(
                downTime, now, androidAction,
                count, props, coords,
                0, buttons, 1.0f, 1.0f, 0, 0,
                InputDevice.SOURCE_TOUCHSCREEN, 0
        );
        injectEvent(ev);
        ev.recycle();

        if (action == 1) {
            slots[slotIdx].active = false;
        } else if (action == 3) {
            for (int i = 0; i < MAX_POINTERS; i++) {
                slots[i].active = false;
            }
        }
        return downTime;
    }

    private static void injectEvent(InputEvent ev) {
        try {
            // INJECT_INPUT_EVENT_MODE_ASYNC = 0 (never blocks the control thread!)
            sInjectInputEvent.invoke(sInputManager, ev, 0);
        } catch (Throwable t) {
            System.err.println("lume-mirror-server: injectInputEvent failed: " + t);
        }
    }

    private static void setDisplayPower(boolean on) {
        int mode = on ? 2 : 0; // POWER_MODE_NORMAL : POWER_MODE_OFF
        try {
            Class<?> sc = Class.forName("android.view.SurfaceControl");
            long[] ids = (long[]) sc.getMethod("getPhysicalDisplayIds").invoke(null);
            if (ids != null && ids.length > 0) {
                IBinder token = (IBinder) sc.getMethod("getPhysicalDisplayToken", long.class)
                        .invoke(null, ids[0]);
                if (token != null) {
                    sc.getMethod("setDisplayPowerMode", IBinder.class, int.class)
                            .invoke(null, token, mode);
                    return;
                }
            }
        } catch (Throwable ignored) {}
        try {
            Class<?> dc = Class.forName("com.android.server.display.DisplayControl");
            long[] ids = (long[]) dc.getMethod("getPhysicalDisplayIds").invoke(null);
            if (ids != null && ids.length > 0) {
                IBinder token = (IBinder) dc.getMethod("getPhysicalDisplayToken", long.class)
                        .invoke(null, ids[0]);
                if (token != null) {
                    Class<?> sc = Class.forName("android.view.SurfaceControl");
                    sc.getMethod("setDisplayPowerMode", IBinder.class, int.class)
                            .invoke(null, token, mode);
                }
            }
        } catch (Throwable t) {
            System.err.println("lume-mirror-server: setDisplayPower failed: " + t);
        }
    }

    private static void putIntBE(byte[] b, int off, int v) {
        b[off] = (byte) (v >>> 24);
        b[off + 1] = (byte) (v >>> 16);
        b[off + 2] = (byte) (v >>> 8);
        b[off + 3] = (byte) v;
    }

    private static void putLongBE(byte[] b, int off, long v) {
        b[off] = (byte) (v >>> 56);
        b[off + 1] = (byte) (v >>> 48);
        b[off + 2] = (byte) (v >>> 40);
        b[off + 3] = (byte) (v >>> 32);
        b[off + 4] = (byte) (v >>> 24);
        b[off + 5] = (byte) (v >>> 16);
        b[off + 6] = (byte) (v >>> 8);
        b[off + 7] = (byte) v;
    }

    /**
     * Minimal, zero-dependency RFC 6455 WebSocket (ws:// and wss://) client for
     * multiplexed binary streaming through `lume-relay`.
     */
    private static final class RelayWsClient implements AutoCloseable {
        private final Socket sock;
        private final DataInputStream in;
        private final OutputStream out;
        private final Object writeLock = new Object();
        private final SecureRandom rng = new SecureRandom();
        private final byte[] mask = new byte[4];
        private byte[] txScratch = new byte[256 * 1024];

        private RelayWsClient(Socket sock) throws IOException {
            this.sock = sock;
            this.in = new DataInputStream(new BufferedInputStream(sock.getInputStream(), 65536));
            this.out = sock.getOutputStream();
        }

        static RelayWsClient connect(String urlStr, String token, String session) throws IOException {
            URI uri = URI.create(urlStr);
            boolean tls = "wss".equalsIgnoreCase(uri.getScheme());
            String host = uri.getHost();
            int port = uri.getPort();
            if (port < 0) port = tls ? 443 : 80;
            String path = uri.getRawPath();
            if (path == null || path.isEmpty()) path = "/";
            if (uri.getRawQuery() != null) path += "?" + uri.getRawQuery();

            Socket sock;
            if (tls) {
                Socket raw = new Socket();
                raw.connect(new InetSocketAddress(host, port), 8000);
                sock = ((SSLSocketFactory) SSLSocketFactory.getDefault())
                        .createSocket(raw, host, port, true);
            } else {
                sock = new Socket();
                sock.connect(new InetSocketAddress(host, port), 8000);
            }
            sock.setTcpNoDelay(true);
            // Cap TCP send buffer to 64 KB on 4G/WAN so cellular congestion triggers fast ABR
            // backpressure instead of queueing 500+ ms of stale frames in the kernel!
            try { sock.setSendBufferSize(65536); } catch (Throwable ignored) {}
            try { sock.setTrafficClass(0x90); } catch (Throwable ignored) {}
            sock.setSoTimeout(15_000);

            RelayWsClient client = new RelayWsClient(sock);

            byte[] keyBytes = new byte[16];
            client.rng.nextBytes(keyBytes);
            String wsKey = Base64.getEncoder().encodeToString(keyBytes);
            String hostHdr = (port == (tls ? 443 : 80)) ? host : (host + ":" + port);
            String req = "GET " + path + " HTTP/1.1\r\n"
                    + "Host: " + hostHdr + "\r\n"
                    + "Upgrade: websocket\r\n"
                    + "Connection: Upgrade\r\n"
                    + "Sec-WebSocket-Key: " + wsKey + "\r\n"
                    + "Sec-WebSocket-Version: 13\r\n\r\n";
            client.out.write(req.getBytes(StandardCharsets.US_ASCII));
            client.out.flush();

            // Read HTTP Upgrade response headers until CRLFCRLF.
            ByteArrayOutputStream hdrBuf = new ByteArrayOutputStream(512);
            int state = 0;
            while (state < 4) {
                int b = client.in.read();
                if (b < 0) throw new EOFException("relay closed during WS handshake");
                hdrBuf.write(b);
                if (hdrBuf.size() > 8192) throw new IOException("WS handshake header too large");
                if ((state == 0 || state == 2) && b == '\r') state++;
                else if ((state == 1 || state == 3) && b == '\n') state++;
                else state = (b == '\r') ? 1 : 0;
            }
            String statusLine = hdrBuf.toString(StandardCharsets.US_ASCII.name()).split("\r\n", 2)[0];
            if (!statusLine.contains(" 101")) {
                throw new IOException("WS upgrade failed: " + statusLine);
            }

            // Send stream_join JSON frame and wait for stream_ready.
            String joinJson = "{\"type\":\"stream_join\",\"token\":\"" + escapeJson(token)
                    + "\",\"session\":\"" + escapeJson(session) + "\"}";
            byte[] joinBytes = joinJson.getBytes(StandardCharsets.UTF_8);
            client.sendFrame(0x1, joinBytes, 0, joinBytes.length);

            while (true) {
                WsFrame f = client.readFrame();
                if (f == null) throw new EOFException("relay closed before stream_ready");
                if (f.opcode == 0x1) {
                    String txt = new String(f.payload, StandardCharsets.UTF_8);
                    if (txt.contains("stream_ready")) {
                        sock.setSoTimeout(0);
                        return client;
                    }
                    if (txt.contains("\"error\"")) {
                        throw new IOException("relay rejected stream_join: " + txt);
                    }
                } else if (f.opcode == 0x9) {
                    client.sendFrame(0xA, f.payload, 0, f.payload.length);
                } else if (f.opcode == 0x8) {
                    throw new IOException("relay sent Close before stream_ready");
                }
            }
        }

        void sendFrame(int opcode, byte[] data, int off, int len) throws IOException {
            synchronized (writeLock) {
                rng.nextBytes(mask);
                int hdrLen = 2 + (len <= 125 ? 0 : (len <= 65535 ? 2 : 8)) + 4;
                int total = hdrLen + len;
                if (txScratch.length < total) {
                    txScratch = new byte[Math.max(total, txScratch.length * 2)];
                }
                int p = 0;
                txScratch[p++] = (byte) (0x80 | (opcode & 0x0F));
                if (len <= 125) {
                    txScratch[p++] = (byte) (0x80 | len);
                } else if (len <= 65535) {
                    txScratch[p++] = (byte) (0x80 | 126);
                    txScratch[p++] = (byte) ((len >>> 8) & 0xFF);
                    txScratch[p++] = (byte) (len & 0xFF);
                } else {
                    txScratch[p++] = (byte) (0x80 | 127);
                    putLongBE(txScratch, p, len);
                    p += 8;
                }
                txScratch[p++] = mask[0];
                txScratch[p++] = mask[1];
                txScratch[p++] = mask[2];
                txScratch[p++] = mask[3];
                for (int i = 0; i < len; i++) {
                    txScratch[p + i] = (byte) (data[off + i] ^ mask[i & 3]);
                }
                out.write(txScratch, 0, total);
                out.flush();
            }
        }

        WsFrame readFrame() throws IOException {
            int b0 = in.read();
            if (b0 < 0) return null;
            int b1 = in.read();
            if (b1 < 0) return null;
            int opcode = b0 & 0x0F;
            boolean masked = (b1 & 0x80) != 0;
            long len = b1 & 0x7F;
            if (len == 126) {
                len = in.readUnsignedShort();
            } else if (len == 127) {
                len = in.readLong();
            }
            if (len < 0 || len > 16 * 1024 * 1024) {
                throw new IOException("invalid WS frame length: " + len);
            }
            byte[] m = null;
            if (masked) {
                m = new byte[4];
                in.readFully(m);
            }
            byte[] payload = new byte[(int) len];
            in.readFully(payload);
            if (m != null) {
                for (int i = 0; i < payload.length; i++) {
                    payload[i] ^= m[i & 3];
                }
            }
            return new WsFrame(opcode, payload);
        }

        OutputStream binaryOutputStream() {
            return new OutputStream() {
                @Override
                public void write(int b) throws IOException {
                    byte[] one = new byte[] { (byte) b };
                    sendFrame(0x2, one, 0, 1);
                }

                @Override
                public void write(byte[] b, int off, int len) throws IOException {
                    if (len > 0) {
                        sendFrame(0x2, b, off, len);
                    }
                }
            };
        }

        InputStream binaryInputStream() {
            return new InputStream() {
                private byte[] cur = null;
                private int pos = 0;

                private boolean refill() throws IOException {
                    while (true) {
                        WsFrame f = readFrame();
                        if (f == null || f.opcode == 0x8) return false;
                        if (f.opcode == 0x9) {
                            sendFrame(0xA, f.payload, 0, f.payload.length);
                            continue;
                        }
                        if (f.opcode == 0x2 && f.payload.length > 0) {
                            cur = f.payload;
                            pos = 0;
                            return true;
                        }
                    }
                }

                @Override
                public int read() throws IOException {
                    if (cur == null || pos >= cur.length) {
                        if (!refill()) return -1;
                    }
                    return cur[pos++] & 0xFF;
                }

                @Override
                public int read(byte[] b, int off, int len) throws IOException {
                    if (cur == null || pos >= cur.length) {
                        if (!refill()) return -1;
                    }
                    int avail = cur.length - pos;
                    int n = Math.min(len, avail);
                    System.arraycopy(cur, pos, b, off, n);
                    pos += n;
                    return n;
                }
            };
        }

        @Override
        public void close() throws IOException {
            try { sendFrame(0x8, new byte[0], 0, 0); } catch (Throwable ignored) {}
            sock.close();
        }

        private static String escapeJson(String s) {
            return s.replace("\\", "\\\\").replace("\"", "\\\"");
        }

        private static final class WsFrame {
            final int opcode;
            final byte[] payload;
            WsFrame(int opcode, byte[] payload) {
                this.opcode = opcode;
                this.payload = payload;
            }
        }
    }
}
