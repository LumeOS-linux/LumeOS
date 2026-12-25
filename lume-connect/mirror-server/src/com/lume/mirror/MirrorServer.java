package com.lume.mirror;

import android.content.AttributionSource;
import android.content.pm.ProviderInfo;
import android.hardware.display.DisplayManager;
import android.hardware.display.VirtualDisplay;
import android.media.MediaCodec;
import android.media.MediaCodecInfo;
import android.media.MediaFormat;
import android.net.LocalServerSocket;
import android.net.LocalSocket;
import android.net.LocalSocketAddress;
import android.os.Binder;
import android.os.Bundle;
import android.os.IBinder;
import android.os.Parcel;
import android.os.ParcelFileDescriptor;
import android.os.RemoteException;
import android.os.SystemClock;
import android.view.InputDevice;
import android.view.InputEvent;
import android.view.KeyCharacterMap;
import android.view.KeyEvent;
import android.view.MotionEvent;
import android.view.Surface;

import java.io.BufferedInputStream;
import java.io.BufferedReader;
import java.io.ByteArrayOutputStream;
import java.io.DataInputStream;
import java.io.EOFException;
import java.io.File;
import java.io.FileOutputStream;
import java.io.IOException;
import java.io.InputStream;
import java.io.InputStreamReader;
import java.io.OutputStream;
import java.lang.reflect.Method;
import java.math.BigInteger;
import java.net.InetAddress;
import java.net.InetSocketAddress;
import java.net.ServerSocket;
import java.net.Socket;
import java.net.SocketTimeoutException;
import java.net.URI;
import java.nio.ByteBuffer;
import java.nio.CharBuffer;
import java.nio.charset.StandardCharsets;
import java.security.AlgorithmParameters;
import java.security.GeneralSecurityException;
import java.security.KeyFactory;
import java.security.KeyPair;
import java.security.KeyPairGenerator;
import java.security.MessageDigest;
import java.security.SecureRandom;
import java.security.interfaces.ECPublicKey;
import java.security.spec.ECGenParameterSpec;
import java.security.spec.ECParameterSpec;
import java.security.spec.ECPoint;
import java.security.spec.ECPublicKeySpec;
import java.text.Normalizer;
import java.util.Arrays;
import java.util.Base64;
import java.util.LinkedHashSet;
import java.util.Set;
import java.util.concurrent.CountDownLatch;
import java.util.concurrent.TimeUnit;
import java.util.concurrent.locks.ReentrantLock;

import javax.crypto.Cipher;
import javax.crypto.KeyAgreement;
import javax.crypto.Mac;
import javax.crypto.spec.GCMParameterSpec;
import javax.crypto.spec.SecretKeySpec;
import javax.net.ssl.SSLParameters;
import javax.net.ssl.SSLSocket;
import javax.net.ssl.SSLSocketFactory;

/**
 * The phone's side of lume-mirror: its screen as video, and the input that comes back.
 *
 * Runs as the shell user (Shizuku through Lume Connect, or adb):
 *   CLASSPATH=lume-mirror-server.dex app_process / com.lume.mirror.MirrorServer \
 *       key=&lt;the PC's public key&gt; listen=0 [from=adb] | relay=&lt;ws url&gt; session=&lt;id&gt; \
 *       codec=h265 max_size=1600 max_fps=60 bitrate=14000000 [wake=0] [again=1] [host=&lt;base64&gt;]
 *
 * No secret is on that command line, nor on any other. Each side makes a P-256 key pair for the
 * session; ours is printed ("LUME_KEY="), and both public keys travel by the connection that
 * started us, which has to be trusted to pass them on as they are. Everything else is sealed with
 * what they agree on ({@link Keys}): what listens on the network only talks to whoever holds the
 * other key.
 *
 * There is one of us at a time ({@link #takeOver}), and whatever ends us, nothing stays pressed on
 * the phone and it is turned as it was ({@link #quit}).
 *
 * Records, both ways: length (u32), AES-256-GCM of the message. What is in them, big endian:
 *   video:   flags and time (u64: 63 codec config, 62 keyframe, 61 {@link #sendStatus}), payload
 *   control: 0  KEY    action(u8) keycode(i32) meta(i32)
 *            1  TEXT   utf-8
 *            2  TOUCH  action(u8: 0 down, 1 up, 2 move, 3 cancel) id(u8) x(u16) y(u16)
 *            3  SCROLL x(u16) y(u16) horizontal(f32) vertical(f32)
 *            11 STREAM on(u8): off lets go of the encoder and of the virtual display
 *            12 ROTATE
 *            13 PING   nothing for {@link #SILENCE_MS} ends us
 *            14 AGAIN  the video from its beginning: the decoder there is a new one
 *            15 FINE   longest(u16): the longest side of the picture from here on
 *            16 PANEL  on(u8): off darkens the phone's own screen while it is seen here ({@link Panel})
 *            17 UNLOCK at(u32: ms since we connected) utf-8: the PIN or password, typed on the lock ({@link Unlock})
 * Points are fractions of the screen, 65535 its far edge.
 */
public final class MirrorServer {
    private static final int MAX_POINTERS = 10;
    private static final long FLAG_CONFIG = 1L << 63;
    private static final long FLAG_KEYFRAME = 1L << 62;
    private static final long FLAG_STATUS = 1L << 61;
    private static final long PTS_MASK = FLAG_STATUS - 1L;

    private static final int STATUS_LOCKED = 1;
    private static final int STATUS_SIZE = 2;
    private static final int STATUS_CODEC = 3;
    private static final int STATUS_PANEL = 4;
    /** 1: it was typed and was not it. 2: it was not typed; the name of the window that is in the
     * way of it comes after, where there is one. */
    private static final int STATUS_STILL_LOCKED = 5;
    /** Turned off on the phone: not to be begun again by itself. */
    private static final int STATUS_TURNED_OFF = 6;
    /** 1: what fills the screen is an app that lets nobody see it elsewhere. 0: no longer. */
    private static final int STATUS_GUARDED = 7;

    /** How long the PC may take to connect. */
    private static final long CONNECT_MS = 15_000;
    /** Not longer: a PC that cannot reach us goes to the relay, and starts another one of us. */
    private static final long LISTEN_MS = 8_000;
    /** The PC says something every 10 s. */
    private static final long SILENCE_MS = 35_000;
    /** How often to look whether the phone was turned or locked. */
    private static final long LOOK_MS = 250;

    /** Guards the ones below, and is told when they change. */
    private static final Object sLock = new Object();
    private static boolean sRunning = true;
    private static boolean sStreaming = true;
    private static boolean sAgain;
    /** The longest side of the picture; 0 for all of the screen's. */
    private static int sMaxSize;
    /** What it is never longer than, whatever the PC says; 0 for no such thing. */
    private static int sMost;
    /** The picture that is being made. */
    private static int[] sSize = { 0, 0 };
    private static long sHeard;

    /** Every phone's encoder has always been asked for as much. */
    private static final int USUAL_MOST = 1600;
    /** The PC asks for no more by the relay, and neither do its later wishes get it. */
    private static final int RELAY_MOST = 1280;

    // The size of the display as it is turned now.
    private static volatile int sDisplayW = 1080;
    private static volatile int sDisplayH = 1920;

    private static Object sDisplayManager;
    private static Method sGetDisplayInfo;
    private static Object sInputManager;
    private static Method sInjectInputEvent;
    private static Object sWindowManager;
    private static Object sPowerManager;

    /** The rotation the phone had to keep before we turned it: -1 for none, null if we did not. */
    private static Integer sRotationBefore;

    public static void main(String[] args) {
        if (args.length == 1 && args[0].equals(Panel.GUARD)) {
            Panel.guard();
            return;
        }
        String pcKey = null;
        String relayUrl = null;
        String relaySession = null;
        int listenPort = 0;
        boolean fromAdb = false;
        String codec = "h265";
        int maxSize = 1600;
        int maxFps = 60;
        int bitrate = 14_000_000;
        boolean wakes = true;
        boolean isAgain = false;
        String host = "";

        for (String arg : args) {
            int eq = arg.indexOf('=');
            if (eq <= 0) continue;
            String v = arg.substring(eq + 1);
            switch (arg.substring(0, eq)) {
                case "key": pcKey = v; break;
                case "relay": relayUrl = v; break;
                case "session": relaySession = v; break;
                case "listen": listenPort = Integer.parseInt(v); break;
                case "from": fromAdb = "adb".equals(v); break;
                case "codec": codec = v; break;
                case "max_size": maxSize = Integer.parseInt(v); break;
                case "max_fps": maxFps = Integer.parseInt(v); break;
                case "bitrate": bitrate = Integer.parseInt(v); break;
                case "host": host = new String(Base64.getUrlDecoder().decode(v), StandardCharsets.UTF_8); break;
                case "again": isAgain = "1".equals(v); break;
                case "wake": wakes = !"0".equals(v); break;
                default: break;
            }
        }
        if (pcKey == null || (relayUrl != null && relaySession == null)) {
            System.err.println("lume-mirror-server: missing key=, or session= with relay=");
            System.exit(2);
        }

        int status = 0;
        try {
            initSystemServices();
            takeOver();
            Keys keys = new Keys(pcKey);
            Link link = relayUrl != null
                    ? Link.overRelay(keys, relayUrl, relaySession)
                    : Link.overTcp(keys, listenPort, fromAdb);
            synchronized (sLock) {
                sHeard = SystemClock.uptimeMillis();
            }
            Thread control = new Thread(() -> runControlLoop(link.control), "lume-mirror-ctrl");
            control.setPriority(Thread.MAX_PRIORITY);
            control.setDaemon(true);
            control.start();

            sHevc = "h265".equalsIgnoreCase(codec);
            // A word of the PC's may have come first.
            synchronized (sLock) {
                if (sMaxSize == 0) sMaxSize = maxSize;
            }
            // The PC may not have heard that it was turned off here: it begins again by itself.
            if (isAgain && App.wasOff()) App.isOff = true;
            else App.tell(relayUrl != null ? "relay" : link.way, host);
            Guarded.begin();
            runVideo(link.video, maxFps, bitrate, relayUrl != null, wakes);
        } catch (Throwable t) {
            System.err.println("lume-mirror-server: " + t);
            t.printStackTrace(System.err);
            status = 1;
        }
        quit(status);
    }

    /** The only way out: whoever comes first lets go of what is down, and ends the process. */
    private static synchronized void quit(int status) {
        // First of all: nothing that may get stuck comes before the panel.
        Panel.end();
        Unlock.end();
        Held.letGo();
        restoreRotation();
        // Not left to the threads: one may wait for a socket nobody will write to anymore.
        System.out.flush();
        System.exit(status);
    }

    /**
     * Ends the one of us that still runs, whose PC went without a word, and stands where the next
     * one looks for us. The name is anybody's to take, so both ends look at who the other one is.
     */
    private static void takeOver() {
        LocalSocketAddress name = new LocalSocketAddress("lume-mirror-server");
        for (int i = 0; i < 40; i++) {
            try {
                LocalServerSocket ours = new LocalServerSocket(name.getName());
                Thread next = new Thread(() -> awaitNext(ours), "lume-mirror-next");
                next.setDaemon(true);
                next.start();
                return;
            } catch (IOException taken) {
                // By one of us, or it would not do what we ask.
            }
            try (LocalSocket other = new LocalSocket()) {
                other.connect(name);
                if (!isOurs(other)) break;
                // It closes when that one is gone.
                other.setSoTimeout(1500);
                try {
                    if (other.getInputStream().read() < 0) continue;
                } catch (IOException stuck) {
                    android.os.Process.killProcess(other.getPeerCredentials().getPid());
                }
            } catch (IOException gone) {
                // Just now.
            }
            SystemClock.sleep(50);
        }
        System.err.println("lume-mirror-server: another one may still run");
    }

    private static void awaitNext(LocalServerSocket ours) {
        while (true) {
            try {
                LocalSocket next = ours.accept();
                if (isOurs(next)) {
                    System.err.println("lume-mirror-server: another one takes over");
                    quit(0);
                }
                next.close();
            } catch (IOException e) {
                return;
            }
        }
    }

    /** Whether the shell user or root is at the other end: no app is. */
    private static boolean isOurs(LocalSocket other) throws IOException {
        int uid = other.getPeerCredentials().getUid();
        return uid == 0 || uid == 2000;
    }

    // -------------------------------------------------------------------------
    // The connection
    // -------------------------------------------------------------------------

    /** What both sides know, from the two public keys and their own private one. */
    private static final class Keys {
        private final byte[] root;

        Keys(String pcKey) throws GeneralSecurityException {
            KeyPairGenerator gen = KeyPairGenerator.getInstance("EC");
            gen.initialize(new ECGenParameterSpec("secp256r1"));
            KeyPair ours = gen.generateKeyPair();

            byte[] theirs = Base64.getDecoder().decode(pcKey);
            if (theirs.length != 65 || theirs[0] != 4) {
                throw new GeneralSecurityException("not a P-256 public key");
            }
            AlgorithmParameters curve = AlgorithmParameters.getInstance("EC");
            curve.init(new ECGenParameterSpec("secp256r1"));
            ECPoint point = new ECPoint(
                    new BigInteger(1, Arrays.copyOfRange(theirs, 1, 33)),
                    new BigInteger(1, Arrays.copyOfRange(theirs, 33, 65)));
            KeyAgreement agreement = KeyAgreement.getInstance("ECDH");
            agreement.init(ours.getPrivate());
            agreement.doPhase(KeyFactory.getInstance("EC").generatePublic(
                    new ECPublicKeySpec(point, curve.getParameterSpec(ECParameterSpec.class))), true);

            byte[] mine = new byte[65];
            ECPoint w = ((ECPublicKey) ours.getPublic()).getW();
            mine[0] = 4;
            putUnsigned(mine, 1, w.getAffineX());
            putUnsigned(mine, 33, w.getAffineY());
            MessageDigest salt = MessageDigest.getInstance("SHA-256");
            salt.update(theirs);
            salt.update(mine);
            root = hmac(salt.digest(), agreement.generateSecret());
            System.out.println("LUME_KEY=" + Base64.getEncoder().encodeToString(mine));
            System.out.flush();
        }

        /** HKDF, one block. */
        byte[] derive(String what) throws GeneralSecurityException {
            byte[] info = what.getBytes(StandardCharsets.US_ASCII);
            byte[] block = Arrays.copyOf(info, info.length + 1);
            block[info.length] = 1;
            return hmac(root, block);
        }

        private static byte[] hmac(byte[] key, byte[] data) throws GeneralSecurityException {
            Mac mac = Mac.getInstance("HmacSHA256");
            mac.init(new SecretKeySpec(key, "HmacSHA256"));
            return mac.doFinal(data);
        }

        private static void putUnsigned(byte[] out, int off, BigInteger v) {
            byte[] b = v.toByteArray();
            int from = Math.max(0, b.length - 32);
            System.arraycopy(b, from, out, off + 32 - (b.length - from), b.length - from);
        }
    }

    /** One direction of the connection. Each has a key of its own, so that counting is enough. */
    private static final class Seal {
        /** Far more than a session has, and what one key is good for. */
        private static final long MAX_RECORDS = 1L << 32;

        private final Cipher cipher = Cipher.getInstance("AES/GCM/NoPadding");
        private final SecretKeySpec key;
        private final int mode;
        private final byte[] nonce = new byte[12];
        private long count;

        Seal(Keys keys, String what, int mode) throws GeneralSecurityException {
            this.key = new SecretKeySpec(keys.derive(what), "AES");
            this.mode = mode;
        }

        Cipher next() throws GeneralSecurityException {
            if (count >= MAX_RECORDS) throw new GeneralSecurityException("too long a session");
            putLongBE(nonce, 4, count++);
            cipher.init(mode, key, new GCMParameterSpec(128, nonce));
            return cipher;
        }
    }

    private static final class VideoOut {
        private final OutputStream out;
        private final Seal seal;
        private byte[] plain = new byte[256 * 1024];
        private byte[] record = new byte[256 * 1024 + 64];

        VideoOut(OutputStream out, Seal seal) {
            this.out = out;
            this.seal = seal;
        }

        void send(long flags, ByteBuffer payload) throws IOException {
            int size = 8 + payload.remaining();
            if (plain.length < size) {
                plain = new byte[size * 2];
                record = new byte[size * 2 + 64];
            }
            putLongBE(plain, 0, flags);
            payload.get(plain, 8, size - 8);
            try {
                int sealed = seal.next().doFinal(plain, 0, size, record, 4);
                putIntBE(record, 0, sealed);
                out.write(record, 0, 4 + sealed);
                out.flush();
            } catch (GeneralSecurityException e) {
                throw new IOException(e);
            }
        }

        void sendStatus(int kind, int... words) throws IOException {
            ByteBuffer b = ByteBuffer.allocate(1 + 2 * words.length);
            b.put((byte) kind);
            for (int word : words) b.putShort((short) word);
            b.flip();
            send(FLAG_STATUS, b);
        }
    }

    private static final class ControlIn {
        private final DataInputStream in;
        private final Seal seal;

        ControlIn(InputStream in, Seal seal) {
            this.in = new DataInputStream(new BufferedInputStream(in, 4096));
            this.seal = seal;
        }

        ByteBuffer next() throws IOException, GeneralSecurityException {
            int size = in.readInt();
            if (size < 17 || size > 64 * 1024) throw new IOException("a record of " + size);
            byte[] sealed = new byte[size];
            in.readFully(sealed);
            return ByteBuffer.wrap(seal.next().doFinal(sealed));
        }
    }

    private static final class Link {
        final VideoOut video;
        final ControlIn control;

        /** How the PC came, in a word for the person. */
        String way = "wifi";

        private Link(Keys keys, OutputStream out, InputStream in) throws GeneralSecurityException {
            Unlock.since = SystemClock.elapsedRealtime();
            video = new VideoOut(out, new Seal(keys, "video", Cipher.ENCRYPT_MODE));
            control = new ControlIn(in, new Seal(keys, "control", Cipher.DECRYPT_MODE));
        }

        /** The PC opens one socket for each, and says which with something only it can know. */
        static Link overTcp(Keys keys, int port, boolean fromAdb) throws Exception {
            byte[] openVideo = keys.derive("open video");
            byte[] openControl = keys.derive("open control");
            Socket video = null;
            Socket control = null;
            // adb brings it to the loopback: nobody on the network needs to see it.
            InetAddress on = fromAdb ? InetAddress.getByAddress(new byte[] { 127, 0, 0, 1 }) : null;
            try (ServerSocket server = new ServerSocket(port, 0, on)) {
                System.out.println("LUME_LISTEN=" + server.getLocalPort());
                System.out.flush();
                long until = SystemClock.elapsedRealtime() + LISTEN_MS;
                while (video == null || control == null) {
                    long left = until - SystemClock.elapsedRealtime();
                    if (left <= 0) throw new SocketTimeoutException("the PC did not connect");
                    server.setSoTimeout((int) left);
                    Socket sock = server.accept();
                    try {
                        sock.setTcpNoDelay(true);
                        // A small buffer: what does not fit through the air lowers the bitrate
                        // instead of waiting in line.
                        sock.setSendBufferSize(98304);
                        sock.setTrafficClass(0x90);
                        sock.setSoTimeout(1000);
                        byte[] open = new byte[32];
                        new DataInputStream(sock.getInputStream()).readFully(open);
                        sock.setSoTimeout(0);
                        if (video == null && MessageDigest.isEqual(open, openVideo)) {
                            video = sock;
                            continue;
                        }
                        if (control == null && MessageDigest.isEqual(open, openControl)) {
                            // It pings: a silence is a network that went without a word.
                            sock.setSoTimeout((int) SILENCE_MS);
                            control = sock;
                            continue;
                        }
                    } catch (IOException ignored) {
                        // Somebody else.
                    }
                    sock.close();
                }
            }
            Link link = new Link(keys, video.getOutputStream(), control.getInputStream());
            byte[] at = video.getLocalAddress().getAddress();
            if (fromAdb) link.way = "cable";
            else if (at.length == 4 && at[0] == 100 && (at[1] & 0xc0) == 64) link.way = "tailnet";
            return link;
        }

        /** We may be there first: only the PC can open the session, for whoever has this key. */
        static Link overRelay(Keys keys, String url, String session) throws Exception {
            StringBuilder key = new StringBuilder();
            for (byte b : keys.derive("relay")) key.append(String.format("%02x", b));
            long until = SystemClock.elapsedRealtime() + CONNECT_MS;
            while (true) {
                try {
                    RelayWsClient ws = RelayWsClient.connect(url, key.toString(), session);
                    return new Link(keys, ws.binaryOutputStream(), ws.binaryInputStream());
                } catch (IOException e) {
                    if (SystemClock.elapsedRealtime() > until) throw e;
                    Thread.sleep(400);
                }
            }
        }
    }

    // -------------------------------------------------------------------------
    // The system
    // -------------------------------------------------------------------------

    private static Object service(String name, String stub) throws Exception {
        IBinder binder = (IBinder) Class.forName("android.os.ServiceManager")
                .getDeclaredMethod("getService", String.class).invoke(null, name);
        return Class.forName(stub).getMethod("asInterface", IBinder.class).invoke(null, binder);
    }

    private static void initSystemServices() throws Exception {
        sDisplayManager = service("display", "android.hardware.display.IDisplayManager$Stub");
        sGetDisplayInfo = sDisplayManager.getClass().getMethod("getDisplayInfo", int.class);
        sWindowManager = service("window", "android.view.IWindowManager$Stub");
        sPowerManager = service("power", "android.os.IPowerManager$Stub");

        // InputManagerGlobal since Android 14.
        Class<?> input;
        try {
            input = Class.forName("android.hardware.input.InputManagerGlobal");
        } catch (ClassNotFoundException e) {
            input = Class.forName("android.hardware.input.InputManager");
        }
        sInputManager = input.getMethod("getInstance").invoke(null);
        sInjectInputEvent = input.getMethod("injectInputEvent", InputEvent.class, int.class);
    }

    /** Width, height and rotation of the display. */
    private static int[] display() {
        try {
            Object info = sGetDisplayInfo.invoke(sDisplayManager, 0);
            Class<?> type = info.getClass();
            int w = type.getField("logicalWidth").getInt(info);
            int h = type.getField("logicalHeight").getInt(info);
            if (w > 0 && h > 0) {
                return new int[] { w, h, type.getField("rotation").getInt(info) };
            }
        } catch (Throwable t) {
            System.err.println("lume-mirror-server: no display info: " + t);
        }
        return new int[] { sDisplayW, sDisplayH, 0 };
    }

    private static boolean ask(Object service, String method, boolean otherwise) {
        try {
            return (Boolean) service.getClass().getMethod(method).invoke(service);
        } catch (Throwable t) {
            return otherwise;
        }
    }

    private static boolean isLocked() {
        return ask(sWindowManager, "isKeyguardLocked", false);
    }

    /** Turns the screen on, and asks for the lock's PIN, or passes one that has none. */
    private static void wake() {
        if (!ask(sPowerManager, "isInteractive", true)) {
            pressKey(KeyEvent.KEYCODE_WAKEUP);
        }
        if (isLocked()) {
            callFirst(sWindowManager, "dismissKeyguard", new Object[][] { { null, null } });
        }
    }

    /**
     * Types what unlocks the phone, on its lock and nowhere else: Android has no other way in for
     * the shell. What it is is in no log, on no command line and in no file. It is typed once, as
     * the phone counts the wrong ones.
     */
    private static final class Unlock {
        /** How long the lock may take to ask for it. */
        private static final long ASKS_MS = 3_000;
        /** And to be ready for it. */
        private static final long SLIDES_MS = 900;
        /** And for the keys to be its own again. */
        private static final long SETTLES_MS = 300;
        /** And to say whether it was. */
        private static final long TELLS_MS = 3_000;

        /** How old what came may be: the relay may hold it until the phone is back. */
        private static final long OLD_MS = 10_000;
        /** How long the end of us waits for one that was begun. */
        private static final long ENDS_MS = 1_000;
        /** What the lock is called, over the years. Any other name is somebody else's window. */
        private static final Set<String> LOCKS = new LinkedHashSet<>(Arrays.asList(
                "NotificationShade", "StatusBar", "Keyguard", "KeyguardBouncer", "Bouncer"));

        /** When we connected. */
        static volatile long since;
        private static boolean isTrying;
        /** Between the first key and the last one. */
        private static boolean isTyping;
        private static boolean isOver;
        /** Told once, by the thread of the video. */
        private static volatile int still;

        /** Not on the thread that hears the PC. */
        static synchronized void with(ByteBuffer msg) {
            long late = SystemClock.elapsedRealtime() - since - (msg.getInt() & 0xffffffffL);
            CharBuffer secret = StandardCharsets.UTF_8.decode(msg);
            Arrays.fill(msg.array(), (byte) 0);
            if (isTrying || late > OLD_MS) {
                if (!isTrying) {
                    inTheWay = "";
                    still = 2;
                }
                Arrays.fill(secret.array(), '\0');
                return;
            }
            isTrying = true;
            still = 0;
            inTheWay = "";
            Thread it = new Thread(() -> {
                int is = 2;
                try {
                    is = type(secret);
                } catch (InterruptedException | RuntimeException e) {
                    // Not what it says: it may have what was typed in it.
                    System.err.println("lume-mirror-server: not unlocked: " + e.getClass().getName());
                } finally {
                    Arrays.fill(secret.array(), '\0');
                }
                over(is);
            }, "lume-mirror-unlock");
            it.setDaemon(true);
            it.start();
        }

        /**
         * None begins anymore, and one that did comes to its end: digits that were left there
         * would make the next one wrong.
         */
        static synchronized void end() {
            isOver = true;
            long until = SystemClock.uptimeMillis() + ENDS_MS;
            try {
                for (long left; isTyping && (left = until - SystemClock.uptimeMillis()) > 0; ) {
                    Unlock.class.wait(left);
                }
            } catch (InterruptedException e) {
                // Then as it is.
            }
        }

        private static synchronized boolean begins() {
            isTyping = !isOver;
            return isTyping;
        }

        private static synchronized void typed() {
            isTyping = false;
            Unlock.class.notifyAll();
        }

        private static synchronized void over(int is) {
            isTrying = false;
            still = is;
        }

        static void tell(VideoOut out) throws IOException {
            int now = still;
            if (now == 0) return;
            still = 0;
            byte[] name = now == 2 ? inTheWay.getBytes(StandardCharsets.UTF_8) : new byte[0];
            ByteBuffer b = ByteBuffer.allocate(3 + name.length);
            b.put((byte) STATUS_STILL_LOCKED).putShort((short) now).put(name).flip();
            out.send(FLAG_STATUS, b);
        }

        /** 0 when it is unlocked. */
        private static int type(CharBuffer secret) throws InterruptedException {
            KeyEvent[][] keys = new KeyEvent[secret.length()][];
            KeyCharacterMap map = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD);
            for (int i = 0; i < keys.length; i++) {
                keys[i] = map.getEvents(new char[] { secret.charAt(i) });
                // Without a key of its own, all of it would be another one.
                if (keys[i] == null) return 2;
            }
            wake();
            // Asked anew: after a wrong one the lock takes no more keys, and somebody may have
            // typed some of it there.
            if (!isAsked(SETTLES_MS)) return refused();
            pressKey(KeyEvent.KEYCODE_BACK);
            Thread.sleep(SETTLES_MS);
            wake();
            if (!isAsked(SLIDES_MS)) return refused();
            if (!begins()) return 2;
            try {
                for (KeyEvent[] one : keys) {
                    // Some phones look at it without being told to: the rest is not for what comes next.
                    if (!isLocked()) return 0;
                    for (KeyEvent ev : one) inject(ev);
                }
                for (int i = 0; i < 4; i++) {
                    if (!isLocked()) return 0;
                    Thread.sleep(50);
                }
                // A call may have come over it.
                if (!isLockFocused()) return refused();
                pressKey(KeyEvent.KEYCODE_ENTER);
            } finally {
                typed();
            }
            long until = SystemClock.uptimeMillis() + TELLS_MS;
            while (isLocked()) {
                if (SystemClock.uptimeMillis() > until) return 1;
                Thread.sleep(50);
            }
            return 0;
        }

        /** What is in front is not the lock, or it is not locked anymore. */
        private static int refused() {
            if (!isLocked()) return 0;
            // It may be an app: its name is for the PC's screen, and in no log.
            System.err.println("lume-mirror-server: not unlocked: the lock is not in front");
            if (!LOCKS.contains(front)) inTheWay = front.length() > 200 ? front.substring(0, 200) : front;
            return 2;
        }

        /**
         * Whether the lock has the keys, and has had them for `enough`: what is typed while it
         * slides in is lost. It may be under a call.
         */
        private static boolean isAsked(long enough) throws InterruptedException {
            long until = SystemClock.uptimeMillis() + ASKS_MS;
            long from = 0;
            while (isLocked() && SystemClock.uptimeMillis() < until) {
                long now = SystemClock.uptimeMillis();
                if (!isLockFocused()) from = 0;
                else if (from == 0) from = now;
                else if (now - from >= enough) return true;
                Thread.sleep(100);
            }
            return false;
        }

        /** The name of the window that had the keys, when it was looked at last. */
        private static volatile String front = "";
        /** That name, when it is why nothing was typed. */
        private static volatile String inTheWay = "";

        /** Whether the keys are the lock's, by the name of the window that has them. */
        private static boolean isLockFocused() {
            Process it = null;
            try {
                it = new ProcessBuilder("dumpsys", "window", "displays").redirectErrorStream(true).start();
                BufferedReader said = new BufferedReader(new InputStreamReader(it.getInputStream()));
                front = "nothing";
                for (String line; (line = said.readLine()) != null; ) {
                    // mCurrentFocus=Window{9dfbca4 u0 NotificationShade}, the phone's own screen first
                    int at = line.indexOf("mCurrentFocus=Window{");
                    if (at < 0) continue;
                    // All after the user, for a name may have spaces.
                    String[] words = line.substring(at).split(" ", 3);
                    int end = words[words.length - 1].lastIndexOf('}');
                    front = words.length == 3 && end > 0 ? words[2].substring(0, end) : line.trim();
                    break;
                }
                return LOCKS.contains(front);
            } catch (IOException e) {
                return false;
            } finally {
                if (it != null) it.destroy();
            }
        }
    }

    /**
     * Lume's app on this phone, which says to who has it in hand that its screen is seen elsewhere.
     * It is given a binder of ours: whatever ends us, the app hears of it from Android; and by it
     * the app turns us off, with a network or without. An app that does not know of it is not told.
     */
    private static final class App {
        private static final String PACKAGE = "com.lume.connect";
        private static final String AUTHORITY = PACKAGE + ".mirror";
        private static final String INTERFACE = "com.lume.mirror.IMirror";
        private static final int OFF = IBinder.FIRST_CALL_TRANSACTION;
        /** The app may be killed: it is told anew, but not for ever, unless it had lived a while. */
        private static final int TIMES = 3;
        private static final long LIVED_MS = 60_000;
        private static final long AGAIN_MS = 2_000;
        /** The PC is told, if there is a network; and then it is over all the same. */
        private static final long LAST_MS = 400;

        /** The person turned it off. */
        static volatile boolean isOff;
        private static final CountDownLatch isTold = new CountDownLatch(1);

        private static final Binder ours = new Binder() {
            @Override
            protected boolean onTransact(int code, Parcel data, Parcel reply, int flags)
                    throws RemoteException {
                if (code != OFF) return super.onTransact(code, data, reply, flags);
                data.enforceInterface(INTERFACE);
                if (Binder.getCallingUid() != uid()) throw new SecurityException("not Lume's app");
                new Thread(App::off, "lume-mirror-off").start();
                return true;
            }
        };

        /** There from when it was turned off here until the PC's person asks for it. */
        private static final File mark =
                new File(new File(String.valueOf(System.getenv("CLASSPATH"))).getParentFile(), "lume-mirror.off");

        static boolean wasOff() {
            return mark.exists();
        }

        private static void off() {
            // Before anything that may take its time.
            Panel.end();
            Panel.letGo();
            try {
                new FileOutputStream(mark).close();
            } catch (IOException e) {
                System.err.println("lume-mirror-server: not kept that it is off: " + e);
            }
            synchronized (sLock) {
                isOff = true;
                sLock.notifyAll();
            }
            try {
                isTold.await(LAST_MS, TimeUnit.MILLISECONDS);
            } catch (InterruptedException e) {
                // Then it is over now.
            }
            quit(0);
        }

        /** The last thing the PC hears. On the thread of the video. */
        static void tellOff(VideoOut out) throws IOException {
            if (isTold.getCount() == 0) return;
            out.sendStatus(STATUS_TURNED_OFF);
            isTold.countDown();
        }

        static void tell(String way, String host) {
            mark.delete();
            Bundle said = new Bundle();
            said.putInt("v", 1);
            said.putBinder("binder", ours);
            said.putString("way", way);
            said.putString("host", host);
            // The same each time it is told: by it the app knows a session it has heard of.
            said.putLong("since", SystemClock.elapsedRealtime());
            // The app may have to start first: the picture does not wait for it.
            Thread it = new Thread(() -> {
                try {
                    for (int i = 0; i < TIMES; i++) {
                        if (i > 0) Thread.sleep(AGAIN_MS);
                        IBinder app = call(said);
                        if (app == null) return;
                        CountDownLatch gone = new CountDownLatch(1);
                        long from = SystemClock.elapsedRealtime();
                        try {
                            app.linkToDeath(gone::countDown, 0);
                            gone.await();
                        } catch (RemoteException e) {
                            // Already.
                        }
                        if (SystemClock.elapsedRealtime() - from >= LIVED_MS) i = 0;
                    }
                } catch (InterruptedException e) {
                    // Then it is not told again.
                } catch (Throwable t) {
                    System.err.println("lume-mirror-server: the app is not told: " + t);
                }
            }, "lume-mirror-app");
            it.setDaemon(true);
            it.start();
        }

        /** The app's own binder, or null when it knows nothing of this. */
        private static IBinder call(Bundle said) throws Exception {
            Object manager = Class.forName("android.app.ActivityManager").getMethod("getService").invoke(null);
            Object holder = manager.getClass().getMethod("getContentProviderExternal",
                    String.class, int.class, IBinder.class, String.class).invoke(manager, AUTHORITY, 0, ours, "*mirror*");
            if (holder == null) return null;
            try {
                // The name is anybody's to take, where the app has none of it.
                ProviderInfo whose = (ProviderInfo) holder.getClass().getField("info").get(holder);
                if (whose == null || !PACKAGE.equals(whose.packageName)) return null;
                Object provider = holder.getClass().getField("provider").get(holder);
                Bundle back = (Bundle) provider.getClass().getMethod("call", AttributionSource.class,
                        String.class, String.class, String.class, Bundle.class).invoke(provider,
                        new AttributionSource.Builder(android.os.Process.myUid()).setPackageName("com.android.shell").build(),
                        AUTHORITY, "on", null, said);
                return back != null && back.getBoolean("ok") ? back.getBinder("binder") : null;
            } finally {
                manager.getClass().getMethod("removeContentProviderExternalAsUser", String.class,
                        IBinder.class, int.class).invoke(manager, AUTHORITY, ours, 0);
            }
        }

        private static int uid() {
            try {
                Object packages = service("package", "android.content.pm.IPackageManager$Stub");
                for (Method m : packages.getClass().getMethods()) {
                    // The flags are a long since Android 13.
                    if (!m.getName().equals("getPackageUid") || m.getParameterCount() != 3) continue;
                    boolean isLong = m.getParameterTypes()[1] == long.class;
                    return (Integer) m.invoke(packages, PACKAGE, isLong ? (Object) 0L : (Object) 0, 0);
                }
            } catch (Throwable t) {
                System.err.println("lume-mirror-server: whose app it is: " + t);
            }
            return -2;
        }
    }

    /**
     * Whether what fills the screen is an app that forbids to show it elsewhere (FLAG_SECURE), as a
     * bank's: Android gives us black in its place, and the PC says why. It is only told of. What
     * the app hides stays hidden, and which app it is goes nowhere, neither to the PC nor to a log.
     */
    private static final class Guarded {
        /** Asked only once something moved; and while it is so, to hear soon that it no longer is. */
        private static final long ASKS_MS = 1_000;
        private static final long STILL_MS = 500;

        /** A picture went out since it was asked last. */
        static volatile boolean hasMoved;
        private static volatile boolean is;
        private static boolean told;

        static void begin() {
            // Not on the thread of the video: the answer takes tens of milliseconds.
            Thread it = new Thread(() -> {
                try {
                    IBinder windows = (IBinder) Class.forName("android.os.ServiceManager")
                            .getDeclaredMethod("getService", String.class).invoke(null, "window");
                    while (true) {
                        Thread.sleep(is ? STILL_MS : ASKS_MS);
                        // Behind the lock it is as it was: once unlocked, the same app is there.
                        if (!wanted() || (!is && !hasMoved) || isLocked()) continue;
                        hasMoved = false;
                        is = isIt(windows, display());
                    }
                } catch (InterruptedException e) {
                    // Then it is not asked again.
                } catch (Throwable t) {
                    is = false;
                    System.err.println("lume-mirror-server: not asked what is guarded: " + t.getClass().getName());
                }
            }, "lume-mirror-guarded");
            it.setDaemon(true);
            it.start();
        }

        /** On the thread of the video. */
        static void tell(VideoOut out) throws IOException {
            boolean now = is;
            if (told == now) return;
            told = now;
            out.sendStatus(STATUS_GUARDED, now ? 1 : 0);
        }

        private static boolean isIt(IBinder windows, int[] display) throws Exception {
            ParcelFileDescriptor[] pipe = ParcelFileDescriptor.createPipe();
            try (BufferedReader said = new BufferedReader(new InputStreamReader(
                    new ParcelFileDescriptor.AutoCloseInputStream(pipe[0]), StandardCharsets.UTF_8))) {
                try {
                    windows.dumpAsync(pipe[1].getFileDescriptor(), new String[] { "visible" });
                } finally {
                    pipe[1].close();
                }
                return isIt(said, display);
            }
        }

        /**
         * From `dumpsys window visible`, the window in front first. Where it is not plain that all
         * there is to see is the app's, it is not: then the PC shows what comes, as black as it is.
         */
        private static boolean isIt(BufferedReader said, int[] display) throws IOException {
            String type = "";
            String flags = null;
            int[] frame = null;
            boolean isHere = false;
            boolean isDecided = false;
            boolean is = false;
            // To its end: who writes it waits for us.
            for (String line; (line = said.readLine()) != null; ) {
                String s = line.trim();
                if (line.startsWith("  Window #")) {
                    type = "";
                    flags = null;
                    frame = null;
                    isHere = false;
                } else if (s.startsWith("mDisplayId=")) {
                    isHere = s.startsWith("mDisplayId=0 ");
                } else if (s.startsWith("mAttrs=")) {
                    type = word(s, " ty=");
                } else if (flags == null && s.startsWith("fl=")) {
                    flags = " " + s.substring(3) + " ";
                } else if (s.startsWith("Frames:")) {
                    frame = frame(s);
                } else if (s.startsWith("isVisible=true") && isHere && !isDecided && frame != null && flags != null) {
                    // The bars, the keyboard, and what is only laid over it all.
                    if (type.equals("STATUS_BAR") || type.startsWith("NAVIGATION_BAR") || type.equals("INPUT_METHOD")
                            || flags.contains(" NOT_TOUCHABLE ")) continue;
                    boolean isApp = type.equals("BASE_APPLICATION") || type.equals("APPLICATION");
                    boolean isSecure = flags.contains(" SECURE ");
                    boolean isAll = 10L * frame[0] * frame[1] >= 9L * display[0] * display[1];
                    // A dialog of the app's that may be seen: that is worth more than words about it.
                    isDecided = isAll || (isApp && !isSecure);
                    is = isAll && isApp && isSecure;
                }
            }
            return is;
        }

        private static String word(String s, String before) {
            int at = s.indexOf(before);
            if (at < 0) return "";
            int end = s.indexOf(' ', at + before.length());
            return s.substring(at + before.length(), end < 0 ? s.length() : end);
        }

        /** How wide and high, of ` frame=[left,top][right,bottom]`. */
        private static int[] frame(String s) {
            String[] n = word(s, " frame=").split("[\\[\\],]+");
            if (n.length != 5) return null;
            try {
                return new int[] { Integer.parseInt(n[3]) - Integer.parseInt(n[1]), Integer.parseInt(n[4]) - Integer.parseInt(n[2]) };
            } catch (NumberFormatException e) {
                return null;
            }
        }
    }

    /** Calls the version of `method` this Android has, of those with these arguments. */
    private static boolean callFirst(Object service, String method, Object[][] versions) {
        for (Object[] args : versions) {
            for (Method m : service.getClass().getMethods()) {
                if (!m.getName().equals(method) || m.getParameterCount() != args.length) continue;
                try {
                    m.invoke(service, args);
                    return true;
                } catch (Throwable ignored) {
                    // Another one, then.
                }
            }
        }
        return false;
    }

    // -------------------------------------------------------------------------
    // The phone's own screen
    // -------------------------------------------------------------------------

    /**
     * Dark while the PC shows it: only the panel, the phone is awake and takes what the PC says.
     *
     * It is never left dark. Another process of ours, the guard, waits for the end of this one,
     * whatever ends it, and lights it again; without a guard it is not darkened at all. Who presses
     * the phone's button has it back, and it is not taken again. {@link #look} and {@link #rest}
     * are for the thread of the video.
     */
    private static final class Panel {
        static final String GUARD = "guard";
        /** The phone counts the time since it was last used: not longer than its shortest. */
        private static final long USED_MS = 5_000;

        /** Not `synchronized`: {@link #end} waits for nobody who may be stuck. */
        private static final ReentrantLock lock = new ReentrantLock();
        private static boolean wantsDark;
        /** Until it was lit for sure: whoever finds it so tries again. */
        private static boolean isDark;
        /** One of the panels at least took it, when they were darkened last. */
        private static boolean isAnyDark;
        private static String failed = "";
        /** It was lit by hand, or cannot be darkened: not until the PC asks for it anew. */
        private static boolean isGivenUp;
        private static boolean isOver;
        private static volatile int told = -1;
        private static long used;
        private static volatile Process guard;
        private static volatile Guard state = Guard.NONE;

        private enum Guard { NONE, COMING, THERE, FAILED }

        static void want(boolean on) {
            lock.lock();
            try {
                if (isOver) return;
                if (!on && !wantsDark) {
                    isGivenUp = false;
                    // Said again, if it is so again.
                    told = -1;
                }
                wantsDark = !on;
                if (wantsDark) callGuard();
            } finally {
                lock.unlock();
            }
        }

        /** To be called all the time while the phone is seen over there. */
        static void look(VideoOut out) throws Exception {
            lock.lock();
            try {
                if (isOver) return;
                if (isDark && !isAwake()) giveUp();
                if (isDark && state != Guard.THERE) light();
                if (wantsDark && !isDark) {
                    if (state == Guard.THERE) {
                        boolean isAll = power(false);
                        isDark = isAnyDark;
                        if (!isAll) giveUp();
                    } else if (state == Guard.FAILED) {
                        state = Guard.NONE;
                        giveUp();
                    } else {
                        callGuard();
                    }
                } else if (!wantsDark && isDark) {
                    light();
                }
                long now = SystemClock.uptimeMillis();
                if (isDark && now - used >= USED_MS) {
                    used = now;
                    stayAwake(now);
                }
            } finally {
                lock.unlock();
            }
            tell(out);
        }

        /** Lit, until {@link #look} is called again. True where it could not be: to be called again. */
        static boolean rest(VideoOut out, boolean isLocked) throws Exception {
            lock.lock();
            try {
                // We keep it awake: only its button puts it to sleep, and locks it.
                if (isDark && isLocked) {
                    giveUp();
                } else if (isDark) {
                    light();
                }
            } finally {
                lock.unlock();
            }
            tell(out);
            return isDark;
        }

        /** Whoever has it in hand wants it, or it cannot be done. */
        private static void giveUp() {
            isGivenUp = true;
            wantsDark = false;
            light();
            if (!isAwake()) pressKey(KeyEvent.KEYCODE_WAKEUP);
        }

        static void end() {
            boolean isOurs = false;
            try {
                isOurs = lock.tryLock(500, TimeUnit.MILLISECONDS);
            } catch (InterruptedException e) {
                // Then without it.
            }
            isOver = true;
            if (isDark && !isAwake()) isDark = false;
            for (int i = 0; isDark && i < 3; i++) {
                if (i > 0) SystemClock.sleep(50);
                light();
            }
            // Not lit, or with somebody in the middle of it, the guard has the last word.
            if (isDark || !isOurs || guard == null) return;
            try {
                // It need not do it again: another one of us may have darkened it by then.
                guard.getOutputStream().write('q');
                guard.getOutputStream().flush();
            } catch (IOException gone) {
                // Then it does.
            }
        }

        /** After {@link #end}, which keeps the lock, where we go on for a while: the thread of the
         * video would wait for it, and has something left to say. It is not darkened anymore. */
        static void letGo() {
            if (lock.isHeldByCurrentThread()) lock.unlock();
        }

        /** Without the lock: the PC may read nothing anymore. */
        private static void tell(VideoOut out) throws Exception {
            int now = isDark ? 1 : isGivenUp ? 2 : 0;
            if (told == now) return;
            told = now;
            out.sendStatus(STATUS_PANEL, now);
        }

        /** Asleep it is as dark as it should be, and Android lights it when it wakes. */
        private static boolean isAwake() {
            return ask(sPowerManager, "isInteractive", true);
        }

        private static void light() {
            if (isDark) isDark = !power(true);
        }

        private static void stayAwake(long now) {
            // Nothing is touched: no lights change (1).
            if (!callFirst(sPowerManager, "userActivity", new Object[][] { { 0, now, 0, 1 }, { now, 0, 1 } })) {
                System.err.println("lume-mirror-server: this Android cannot be kept awake");
            }
        }

        /** On a thread of its own, which the picture does not wait for. */
        private static void callGuard() {
            if (state != Guard.NONE) return;
            state = Guard.COMING;
            Thread it = new Thread(() -> {
                try {
                    ProcessBuilder how = new ProcessBuilder("app_process", "/", MirrorServer.class.getName(), GUARD);
                    how.redirectError(ProcessBuilder.Redirect.appendTo(new java.io.File("/dev/null")));
                    guard = how.start();
                    // It says so once it can do it.
                    if (guard.getInputStream().read() != 'r') throw new IOException("it ended");
                    state = Guard.THERE;
                    guard.waitFor();
                    state = Guard.NONE;
                } catch (IOException | InterruptedException e) {
                    System.err.println("lume-mirror-server: no guard for the panel: " + e);
                    state = Guard.FAILED;
                }
            }, "guard");
            it.setDaemon(true);
            it.start();
        }

        /** What the guard does: nothing, until the one that started it is gone. */
        static void guard() {
            try {
                initSystemServices();
                System.out.write('r');
                System.out.flush();
            } catch (Throwable t) {
                System.exit(1);
            }
            try {
                if (System.in.read() == 'q') System.exit(0);
            } catch (IOException gone) {
                // As if it had ended.
            }
            for (int i = 0; i < 50 && isAwake() && !power(true); i++) {
                SystemClock.sleep(200);
            }
            System.exit(0);
        }

        /**
         * The panel's, not the phone's. True when each of them took it. Not by Android 15's own
         * `requestDisplayPower`, which does not do what it says (scrcpy's issue 5530).
         */
        private static boolean power(boolean on) {
            boolean isAll = true;
            if (!on) isAnyDark = false;
            try {
                Class<?> surfaces = Class.forName("android.view.SurfaceControl");
                Class<?> displays = displays(surfaces);
                long[] ids = (long[]) displays.getMethod("getPhysicalDisplayIds").invoke(null);
                Method token = displays.getMethod("getPhysicalDisplayToken", long.class);
                Method mode = surfaces.getMethod("setDisplayPowerMode", IBinder.class, int.class);
                if (ids == null || ids.length == 0) return false;
                for (long id : ids) {
                    try {
                        mode.invoke(null, token.invoke(null, id), on ? 2 : 0);
                        if (!on) isAnyDark = true;
                    } catch (Throwable t) {
                        isAll = fails(on, t);
                    }
                }
                return isAll;
            } catch (Throwable t) {
                return fails(on, t);
            }
        }

        /** False. Tried again and again it is said once. */
        private static boolean fails(boolean on, Throwable t) {
            String why = "the panel cannot be turned " + (on ? "on: " : "off: ") + t;
            if (!why.equals(failed)) System.err.println("lume-mirror-server: " + why);
            failed = why;
            return false;
        }

        /** Who knows the panels: from Android 14 on a class of the system's server. */
        private static Class<?> displays(Class<?> surfaces) throws Exception {
            try {
                surfaces.getMethod("getPhysicalDisplayIds");
                return surfaces;
            } catch (NoSuchMethodException moved) {
                Method make = Class.forName("com.android.internal.os.ClassLoaderFactory").getDeclaredMethod(
                        "createClassLoader", String.class, String.class, String.class, ClassLoader.class,
                        int.class, boolean.class, String.class);
                ClassLoader server = (ClassLoader) make.invoke(null, System.getenv("SYSTEMSERVERCLASSPATH"),
                        null, null, ClassLoader.getSystemClassLoader(), 0, true, null);
                Class<?> displays = server.loadClass("com.android.server.display.DisplayControl");
                Method load = Runtime.class.getDeclaredMethod("loadLibrary0", Class.class, String.class);
                load.setAccessible(true);
                load.invoke(Runtime.getRuntime(), displays, "android_servers");
                return displays;
            }
        }
    }

    private static boolean freezeRotation(int rotation) {
        return callFirst(sWindowManager, "freezeDisplayRotation", new Object[][] {
                { 0, rotation, "lume-mirror" }, { 0, rotation } })
                || callFirst(sWindowManager, "freezeRotation", new Object[][] {
                        { rotation, "lume-mirror" }, { rotation } });
    }

    private static synchronized void rotate() {
        int now = display()[2];
        if (sRotationBefore == null) {
            sRotationBefore = ask(sWindowManager, "isRotationFrozen", false) ? now : -1;
        }
        if (!freezeRotation(now % 2 == 0 ? Surface.ROTATION_90 : Surface.ROTATION_0)) {
            System.err.println("lume-mirror-server: this Android cannot be turned");
        }
    }

    private static synchronized void restoreRotation() {
        if (sRotationBefore == null) return;
        if (sRotationBefore >= 0) {
            freezeRotation(sRotationBefore);
        } else if (!callFirst(sWindowManager, "thawDisplayRotation", new Object[][] {
                { 0, "lume-mirror" }, { 0 } })) {
            callFirst(sWindowManager, "thawRotation", new Object[][] { { "lume-mirror" }, {} });
        }
        sRotationBefore = null;
    }

    // -------------------------------------------------------------------------
    // Video
    // -------------------------------------------------------------------------

    private static int[] computeScaledSize(int w, int h, int maxSize) {
        int longest = Math.max(w, h);
        if (maxSize > 0 && longest > maxSize) {
            double scale = (double) maxSize / longest;
            w = (int) Math.round(w * scale);
            h = (int) Math.round(h * scale);
        }
        // Hardware encoders take multiples of 8.
        return new int[] { Math.max(160, w & ~7), Math.max(160, h & ~7) };
    }

    private static VirtualDisplay createMirrorDisplay(int w, int h, Surface surface) throws Exception {
        Method m = DisplayManager.class.getMethod(
                "createVirtualDisplay",
                String.class, int.class, int.class, int.class, Surface.class
        );
        return (VirtualDisplay) m.invoke(null, "lume-mirror", w, h, 0, surface);
    }

    /** Whether the PC is still there and wants to see something. */
    private static boolean wanted() {
        synchronized (sLock) {
            return sStreaming && isConnected();
        }
    }

    /** Whether the video is to begin anew. */
    private static boolean isAgain() {
        synchronized (sLock) {
            return sAgain;
        }
    }

    /**
     * With {@link #sLock}. A phone that sleeps hears nothing, and what the PC said meanwhile is
     * still to be read when it wakes: that time does not count.
     */
    private static boolean isConnected() {
        return sRunning && SystemClock.uptimeMillis() - sHeard < SILENCE_MS;
    }

    /** Waits until the PC wants to see something. False once it has gone. */
    private static boolean awaitWanted() throws InterruptedException {
        synchronized (sLock) {
            while (isConnected() && !sStreaming && !App.isOff) {
                sLock.wait(SILENCE_MS);
            }
            return isConnected();
        }
    }

    private static void runVideo(VideoOut out, int maxFps,
            int targetBitrate, boolean isRelay, boolean wakes) throws Exception {
        Bitrate bitrate = new Bitrate(targetBitrate, isRelay);
        if (isRelay) {
            synchronized (sLock) {
                sMost = RELAY_MOST;
            }
        }
        while (true) {
            if (App.isOff) {
                App.tellOff(out);
                return;
            }
            // Nobody sees it there: the phone is as it always is.
            while (Panel.rest(out, false)) {
                synchronized (sLock) {
                    if (!isConnected() || sStreaming || App.isOff) break;
                    sLock.wait(LOOK_MS);
                }
            }
            // It has nothing to do with whether the PC looks: it goes on when it does again.
            if (!awaitWanted()) return;
            if (wakes) wake();
            wakes = true;
            Boolean told = null;
            while (wanted()) {
                if (App.isOff) break;
                boolean locked = isLocked();
                if (told == null || told != locked) {
                    out.sendStatus(STATUS_LOCKED, locked ? 1 : 0);
                    told = locked;
                }
                if (!locked) {
                    try {
                        encode(out, maxFps, bitrate);
                    } catch (IllegalStateException | IllegalArgumentException e) {
                        // The encoder's: what does not write, or cannot do as much.
                        if (!askForLess(e)) throw e;
                    }
                } else {
                    // It is unlocked there, by who has it in hand, or by what the PC sends.
                    Unlock.tell(out);
                    Panel.rest(out, true);
                    synchronized (sLock) {
                        if (sRunning && sStreaming) sLock.wait(LOOK_MS);
                    }
                }
            }
        }
    }

    /** Whether to write the denser codec. */
    private static boolean sHevc;

    /** After an encoder failed: a smaller picture, and then the other codec. False when that was all. */
    private static boolean askForLess(RuntimeException why) {
        synchronized (sLock) {
            boolean isLarge = Math.max(sSize[0], sSize[1]) > USUAL_MOST;
            if (!isLarge && !sHevc) return false;
            if (isLarge) {
                sMost = USUAL_MOST;
            } else {
                // Not every phone writes the denser one, whatever it says.
                sHevc = false;
            }
            System.err.println("lume-mirror-server: " + why + ": " + (isLarge ? "at most " + sMost : "H.264")
                    + " from here on");
            return true;
        }
    }

    /** The size of the picture of a screen, as the PC wants it and as it may be. With {@link #sLock}. */
    private static int[] pictureOf(int w, int h) {
        int most = sMost == 0 ? sMaxSize : sMaxSize == 0 ? sMost : Math.min(sMost, sMaxSize);
        return computeScaledSize(w, h, most);
    }

    /** One that is ready to be given a surface. */
    private static MediaCodec encoder(boolean isHevc, int[] size, int maxFps, int bitrate) {
        String mime = isHevc ? MediaFormat.MIMETYPE_VIDEO_HEVC : MediaFormat.MIMETYPE_VIDEO_AVC;
        MediaCodec codec;
        try {
            codec = MediaCodec.createEncoderByType(mime);
        } catch (IOException e) {
            throw new IllegalStateException("no encoder for " + mime, e);
        }
        try {
            MediaFormat fmt = MediaFormat.createVideoFormat(mime, size[0], size[1]);
            fmt.setInteger(MediaFormat.KEY_BIT_RATE, bitrate);
            fmt.setInteger(MediaFormat.KEY_FRAME_RATE, maxFps);
            fmt.setInteger(MediaFormat.KEY_I_FRAME_INTERVAL, 10);
            fmt.setInteger(MediaFormat.KEY_COLOR_FORMAT,
                    MediaCodecInfo.CodecCapabilities.COLOR_FormatSurface);
            // Without it, big frames after a scroll stand in line in the air.
            fmt.setInteger(MediaFormat.KEY_BITRATE_MODE,
                    MediaCodecInfo.EncoderCapabilities.BITRATE_MODE_CBR);
            fmt.setFloat("max-fps-to-encoder", (float) maxFps);
            codec.configure(fmt, null, null, MediaCodec.CONFIGURE_FLAG_ENCODE);
            return codec;
        } catch (RuntimeException e) {
            codec.release();
            throw e;
        }
    }

    /** Sends the screen until it is turned or locked, or nobody wants it. */
    private static void encode(VideoOut out, int maxFps, Bitrate bitrate)
            throws Exception {
        int[] display = display();
        sDisplayW = display[0];
        sDisplayH = display[1];
        boolean isHevc;
        int[] size;
        synchronized (sLock) {
            sAgain = false;
            isHevc = sHevc;
            size = pictureOf(display[0], display[1]);
            sSize = size;
        }
        bitrate.fits(size);

        MediaCodec codec = null;
        Surface surface = null;
        VirtualDisplay mirror = null;
        try {
            codec = encoder(isHevc, size, maxFps, bitrate.now);
            surface = codec.createInputSurface();
            codec.start();
            out.sendStatus(STATUS_SIZE, size[0], size[1]);
            out.sendStatus(STATUS_CODEC, isHevc ? 1 : 0);
            mirror = createMirrorDisplay(size[0], size[1], surface);

            MediaCodec.BufferInfo info = new MediaCodec.BufferInfo();
            long looked = SystemClock.elapsedRealtime();
            boolean seen = false;
            while (wanted() && !isAgain() && !App.isOff) {
                int index = codec.dequeueOutputBuffer(info, 50_000L);
                if (index >= 0) {
                    try {
                        ByteBuffer data = codec.getOutputBuffer(index);
                        if (info.size > 0 && data != null) {
                            data.position(info.offset);
                            data.limit(info.offset + info.size);
                            long flags = info.presentationTimeUs & PTS_MASK;
                            if ((info.flags & MediaCodec.BUFFER_FLAG_CODEC_CONFIG) != 0) {
                                flags |= FLAG_CONFIG;
                            }
                            if ((info.flags & MediaCodec.BUFFER_FLAG_KEY_FRAME) != 0) {
                                flags |= FLAG_KEYFRAME;
                            }
                            long before = System.nanoTime();
                            out.send(flags, data);
                            seen |= (flags & FLAG_KEYFRAME) != 0;
                            Guarded.hasMoved = true;
                            bitrate.wrote(codec, (System.nanoTime() - before) / 1_000_000L);
                        }
                    } finally {
                        codec.releaseOutputBuffer(index, false);
                    }
                }
                long now = SystemClock.elapsedRealtime();
                if (now - looked >= LOOK_MS) {
                    looked = now;
                    int[] next = display();
                    if (next[0] != display[0] || next[1] != display[1] || isLocked()) return;
                    // Not before there is a picture of it over there.
                    if (seen) Panel.look(out);
                    if (seen) Guarded.tell(out);
                }
            }
            // Before the encoder is let go of, which may take longer than there is.
            if (App.isOff) App.tellOff(out);
        } finally {
            if (mirror != null) mirror.release();
            if (codec != null) {
                try { codec.stop(); } catch (IllegalStateException ignored) {}
                codec.release();
            }
            if (surface != null) surface.release();
        }
    }

    /** Lowers the bitrate as soon as a write has to wait, and raises it slowly once none does. */
    private static final class Bitrate {
        /** What a picture of {@link #USUAL} pixels takes. */
        private final int usual;
        private final boolean isRelay;
        private static final int USUAL = 1600 * 744;
        private int target;
        private int least;
        private final long slowMs;
        int now;
        private long changed = System.nanoTime();
        private int fast;

        Bitrate(int target, boolean isRelay) {
            this.usual = target;
            this.isRelay = isRelay;
            this.slowMs = isRelay ? 22 : 14;
            aim(target);
        }

        private void aim(int target) {
            this.target = target;
            this.least = Math.min(target, Math.max(isRelay ? 1_500_000 : 3_000_000, target / 4));
            this.now = target;
        }

        /** A larger picture takes more, up to twice as much. Before its encoder is made. */
        void fits(int[] size) {
            if (isRelay) return;
            double more = Math.max(1, Math.min(2, (double) size[0] * size[1] / USUAL));
            int target = (int) (usual * more);
            if (target != this.target) aim(target);
        }

        void wrote(MediaCodec codec, long ms) {
            long since = System.nanoTime() - changed;
            if (ms >= slowMs) {
                fast = 0;
                if (now > least && since >= 400_000_000L) set(codec, Math.max(least, (int) (now * 0.72)));
            } else if (ms > 5) {
                fast = 0;
            } else if (++fast >= 75 && now < target && since >= 1_500_000_000L) {
                set(codec, Math.min(target, (int) (now * 1.12)));
            }
        }

        private void set(MediaCodec codec, int bitrate) {
            now = bitrate;
            Bundle b = new Bundle();
            b.putInt(MediaCodec.PARAMETER_KEY_VIDEO_BITRATE, bitrate);
            codec.setParameters(b);
            changed = System.nanoTime();
            fast = 0;
        }
    }

    // -------------------------------------------------------------------------
    // Input
    // -------------------------------------------------------------------------

    private static void runControlLoop(ControlIn in) {
        try {
            while (true) {
                ByteBuffer msg = in.next();
                synchronized (sLock) {
                    sHeard = SystemClock.uptimeMillis();
                }
                switch (msg.get()) {
                    case 0:
                        Held.key(msg.get() == 0, msg.getInt(), msg.getInt());
                        break;
                    case 1:
                        type(StandardCharsets.UTF_8.decode(msg).toString());
                        break;
                    case 2:
                        Held.touch(msg.get(), msg.get(), x(msg), y(msg));
                        break;
                    case 3:
                        scroll(x(msg), y(msg), msg.getFloat(), msg.getFloat());
                        break;
                    case 17:
                        Unlock.with(msg);
                        break;
                    case 11: {
                        boolean on = msg.get() != 0;
                        synchronized (sLock) {
                            sStreaming = on;
                            sLock.notifyAll();
                        }
                        break;
                    }
                    case 12:
                        rotate();
                        break;
                    case 16:
                        Panel.want(msg.get() != 0);
                        break;
                    case 15: {
                        int longest = msg.getShort() & 0xffff;
                        synchronized (sLock) {
                            if (longest > 0) sMaxSize = longest;
                            // Finer than the phone itself, or than it may be, is no other picture.
                            if (!Arrays.equals(pictureOf(sDisplayW, sDisplayH), sSize)) sAgain = true;
                        }
                        break;
                    }
                    case 14:
                        synchronized (sLock) {
                            // Nothing there reads the denser one.
                            if (msg.hasRemaining() && msg.get() != 0) sHevc = false;
                            sAgain = true;
                        }
                        break;
                    default:
                        // PING, and what a newer PC may say.
                        break;
                }
            }
        } catch (EOFException ignored) {
            // The window was closed.
        } catch (Throwable t) {
            System.err.println("lume-mirror-server: control: " + t);
        }
        synchronized (sLock) {
            sRunning = false;
            sLock.notifyAll();
        }
        Held.letGo();
        // The other thread may wait for a write nobody reads.
        SystemClock.sleep(1500);
        quit(0);
    }

    /**
     * What the PC holds down on the phone. It comes up when the PC says so, and when we end,
     * whichever thread hears of it first: nobody else would let go of it.
     */
    private static final class Held {
        private static final Touches touches = new Touches();
        private static final Set<Integer> keys = new LinkedHashSet<>();
        private static boolean over;

        static synchronized void key(boolean down, int code, int meta) {
            if (over) return;
            if (down) {
                keys.add(code);
            } else {
                keys.remove(code);
            }
            injectKey(down ? KeyEvent.ACTION_DOWN : KeyEvent.ACTION_UP, code, meta);
        }

        static synchronized void touch(int action, int id, float x, float y) {
            if (!over) touches.touch(action, id, x, y);
        }

        /** All of it, and nothing goes down after it. */
        static synchronized void letGo() {
            over = true;
            touches.cancel();
            for (int code : keys) injectKey(KeyEvent.ACTION_UP, code, 0);
            keys.clear();
        }
    }

    private static float x(ByteBuffer msg) {
        return (msg.getShort() & 0xffff) / 65535f * (sDisplayW - 1);
    }

    private static float y(ByteBuffer msg) {
        return (msg.getShort() & 0xffff) / 65535f * (sDisplayH - 1);
    }

    private static final class Touches {
        private final boolean[] down = new boolean[MAX_POINTERS];
        private final int[] ids = new int[MAX_POINTERS];
        private final float[] xs = new float[MAX_POINTERS];
        private final float[] ys = new float[MAX_POINTERS];
        private long since;

        void touch(int action, int id, float x, float y) {
            if (action == 3) {
                cancel();
                return;
            }
            int slot = -1;
            for (int i = 0; i < MAX_POINTERS && slot < 0; i++) {
                if (down[i] && ids[i] == id) slot = i;
            }
            if (slot < 0) {
                // A move or an end of one that never began.
                if (action != 0) return;
                for (int i = 0; i < MAX_POINTERS && slot < 0; i++) {
                    if (!down[i]) slot = i;
                }
                if (slot < 0) return;
                down[slot] = true;
                ids[slot] = id;
            }
            xs[slot] = x;
            ys[slot] = y;
            int count = count();
            if (count == 1 && action == 0) since = SystemClock.uptimeMillis();
            int what;
            if (action == 2) {
                what = MotionEvent.ACTION_MOVE;
            } else if (count == 1) {
                what = action == 0 ? MotionEvent.ACTION_DOWN : MotionEvent.ACTION_UP;
            } else {
                int index = 0;
                for (int i = 0; i < slot; i++) if (down[i]) index++;
                what = (action == 0 ? MotionEvent.ACTION_POINTER_DOWN : MotionEvent.ACTION_POINTER_UP)
                        | index << MotionEvent.ACTION_POINTER_INDEX_SHIFT;
            }
            send(what, count);
            if (action == 1) down[slot] = false;
        }

        void cancel() {
            int count = count();
            if (count > 0) send(MotionEvent.ACTION_CANCEL, count);
            Arrays.fill(down, false);
        }

        private int count() {
            int count = 0;
            for (boolean d : down) if (d) count++;
            return count;
        }

        private void send(int what, int count) {
            MotionEvent.PointerProperties[] props = new MotionEvent.PointerProperties[count];
            MotionEvent.PointerCoords[] coords = new MotionEvent.PointerCoords[count];
            for (int i = 0, n = 0; i < MAX_POINTERS; i++) {
                if (!down[i]) continue;
                props[n] = new MotionEvent.PointerProperties();
                props[n].id = i;
                props[n].toolType = MotionEvent.TOOL_TYPE_FINGER;
                coords[n] = new MotionEvent.PointerCoords();
                coords[n].x = xs[i];
                coords[n].y = ys[i];
                coords[n].pressure = 1f;
                coords[n].size = 1f;
                n++;
            }
            MotionEvent ev = MotionEvent.obtain(since, SystemClock.uptimeMillis(), what, count,
                    props, coords, 0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_TOUCHSCREEN, 0);
            inject(ev);
            ev.recycle();
        }
    }

    private static void scroll(float x, float y, float horizontal, float vertical) {
        MotionEvent.PointerProperties props = new MotionEvent.PointerProperties();
        // None of its own is an invalid one, and the event is dropped.
        props.id = 0;
        props.toolType = MotionEvent.TOOL_TYPE_MOUSE;
        MotionEvent.PointerCoords coords = new MotionEvent.PointerCoords();
        coords.x = x;
        coords.y = y;
        coords.setAxisValue(MotionEvent.AXIS_HSCROLL, horizontal);
        coords.setAxisValue(MotionEvent.AXIS_VSCROLL, vertical);
        long now = SystemClock.uptimeMillis();
        MotionEvent ev = MotionEvent.obtain(now, now, MotionEvent.ACTION_SCROLL, 1,
                new MotionEvent.PointerProperties[] { props },
                new MotionEvent.PointerCoords[] { coords },
                0, 0, 1f, 1f, 0, 0, InputDevice.SOURCE_MOUSE, 0);
        inject(ev);
        ev.recycle();
    }

    private static KeyCharacterMap sKeys;

    /** Types it on Android's virtual keyboard, where an accented letter is a dead key and one. */
    private static void type(String text) {
        if (sKeys == null) sKeys = KeyCharacterMap.load(KeyCharacterMap.VIRTUAL_KEYBOARD);
        for (int i = 0; i < text.length(); ) {
            int point = text.codePointAt(i);
            i += Character.charCount(point);
            String one = new String(Character.toChars(point));
            KeyEvent[] events = sKeys.getEvents(one.toCharArray());
            String parts = Normalizer.normalize(one, Normalizer.Form.NFD);
            if (events == null && parts.length() == 2) {
                events = sKeys.getEvents(new char[] { parts.charAt(1), parts.charAt(0) });
            }
            if (events == null) {
                System.err.println("lume-mirror-server: no key for U+" + Integer.toHexString(point));
                continue;
            }
            for (KeyEvent ev : events) inject(ev);
        }
    }

    private static void pressKey(int keyCode) {
        injectKey(KeyEvent.ACTION_DOWN, keyCode, 0);
        injectKey(KeyEvent.ACTION_UP, keyCode, 0);
    }

    private static void injectKey(int action, int keyCode, int meta) {
        long now = SystemClock.uptimeMillis();
        inject(new KeyEvent(now, now, action, keyCode, 0, meta,
                KeyCharacterMap.VIRTUAL_KEYBOARD, 0, 0, InputDevice.SOURCE_KEYBOARD));
    }

    private static void inject(InputEvent ev) {
        try {
            // INJECT_INPUT_EVENT_MODE_ASYNC: never waits for the app.
            sInjectInputEvent.invoke(sInputManager, ev, 0);
        } catch (Throwable t) {
            System.err.println("lume-mirror-server: input: " + t);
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

        static RelayWsClient connect(String urlStr, String peerKey, String session) throws IOException {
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
                SSLSocket secure = (SSLSocket) ((SSLSocketFactory) SSLSocketFactory.getDefault())
                        .createSocket(raw, host, port, true);
                SSLParameters params = secure.getSSLParameters();
                params.setEndpointIdentificationAlgorithm("HTTPS");
                secure.setSSLParameters(params);
                sock = secure;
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
            try {
                client.join(host, port, tls, path, peerKey, session);
                return client;
            } catch (IOException | RuntimeException e) {
                sock.close();
                throw e;
            }
        }

        /** The handshake, and the wait for the PC. */
        private void join(String host, int port, boolean tls, String path, String peerKey, String session)
                throws IOException {
            RelayWsClient client = this;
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
            String joinJson = "{\"type\":\"stream_join\",\"session\":\"" + escapeJson(session)
                    + "\",\"peer_key\":\"" + escapeJson(peerKey) + "\"}";
            byte[] joinBytes = joinJson.getBytes(StandardCharsets.UTF_8);
            client.sendFrame(0x1, joinBytes, 0, joinBytes.length);

            while (true) {
                WsFrame f = client.readFrame();
                if (f == null) throw new EOFException("relay closed before stream_ready");
                if (f.opcode == 0x1) {
                    String txt = new String(f.payload, StandardCharsets.UTF_8);
                    if (txt.contains("stream_ready")) {
                        sock.setSoTimeout((int) SILENCE_MS);
                        return;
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
                        // 0: the rest of one that was cut on the way.
                        if ((f.opcode == 0x2 || f.opcode == 0x0) && f.payload.length > 0) {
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
