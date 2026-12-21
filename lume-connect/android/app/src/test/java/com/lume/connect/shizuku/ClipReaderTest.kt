package com.lume.connect.shizuku

import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ClipReaderTest {
    private val apk = "/data/app/~~x==/com.lume.connect-y==/base.apk"

    @Test
    fun shellReadsInProcessAndRootOnlyThroughAUid2000Helper() {
        assertEquals(ClipReader.InProcess, ClipReader.plan(2000, null, null))
        val helper = ClipReader.plan(0, "/debug_ramdisk/su", apk) as ClipReader.Helper
        val line = "CLASSPATH='$apk' exec /system/bin/app_process /system/bin com.lume.connect.shizuku.ClipHelperMain"
        assertEquals(
            listOf(
                // Magisk, KernelSU, APatch.
                listOf("/debug_ramdisk/su", "2000", "-c", line),
                // The su of AOSP userdebug builds (the emulator).
                listOf("/debug_ramdisk/su", "2000", "sh", "-c", line),
            ),
            helper.commands,
        )
        // Root never reads in its own process: that clears the clipboard.
        assertTrue(ClipReader.plan(0, null, apk) is ClipReader.None)
        assertTrue(ClipReader.plan(0, "/sbin/su", null) is ClipReader.None)
        assertTrue(ClipReader.plan(10385, "/sbin/su", apk) is ClipReader.None)
    }

    @Test
    fun suIsLookedForWhereRootManagersPutIt() {
        assertEquals("/debug_ramdisk/su", ClipReader.findSu { it == "/debug_ramdisk/su" || it == "/system/bin/su" })
        assertEquals("/data/adb/ksu/bin/su", ClipReader.findSu { it == "/data/adb/ksu/bin/su" })
        assertNull(ClipReader.findSu { false })
    }

    @Test
    fun onlyPlainContentUrisGoOnAShellLine() {
        assertTrue(ClipReader.safeContentUri("content://media/external/images/media/31"))
        assertTrue(ClipReader.safeContentUri("content://com.lume.connect.fileprovider/received/clip-1734.png"))
        assertTrue(ClipReader.safeContentUri("content://com.android.chrome.FileProvider/images/screenshot/a%20b.png?x=1&y=2"))
        for (bad in listOf(
            "file:///sdcard/a.png", "content://x/'; rm -rf /; '", "content://x/\$(id)", "content://x/`id`",
            "content://x/a b", "content://x/a\nb", "content://", "content://x/" + "a".repeat(3000),
        )) {
            assertFalse(bad, ClipReader.safeContentUri(bad))
        }
    }

    @Test
    fun theApkAndThePackageAreReadSafely() {
        assertEquals("com.lume.connect", ClipReader.packageOf("com.lume.connect:lumeshell\u0000"))
        assertEquals("com.lume.connect.dev", ClipReader.packageOf("com.lume.connect.dev:lumeshell"))
        assertNull(ClipReader.packageOf("evil; rm -rf /:x"))
        assertNull(ClipReader.packageOf(""))
        assertEquals(apk, ClipReader.apkOf("package:$apk\n"))
        assertEquals(apk, ClipReader.apkOf("package:/data/app/a/split_config.arm64_v8a.apk\npackage:$apk\n"))
        assertNull(ClipReader.apkOf("package:/data/app/it's/base.apk"))
        assertNull(ClipReader.apkOf("Error: no package"))
    }
}
