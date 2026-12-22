package com.lume.connect.shizuku

import org.json.JSONObject
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class ClipRulesTest {
    private fun text(t: String, label: String = "", secret: Boolean = false) =
        ClipHelperMain.describeParts(label, t, null, null, secret)!!

    private fun image(uri: String, label: String = "") =
        ClipHelperMain.describeParts(label, null, uri, "image/png", false)!!

    @Test
    fun theHelperDescribesTextAndImagesAndLeavesOutWhatIsTooBig() {
        val t = text("olá", label = "Chrome")
        assertEquals("clip", t.getString("t"))
        assertEquals("olá", t.getString("text"))
        assertEquals("Chrome", t.getString("label"))
        assertFalse(t.getBoolean("secret"))
        assertFalse(t.has("uri"))
        val i = image("content://media/external/images/media/31")
        assertEquals("content://media/external/images/media/31", i.getString("uri"))
        assertEquals("image/png", i.getString("mime"))
        assertFalse(i.has("text"))
        // An image wins over the text of the same item (as the old reader did).
        assertTrue(ClipHelperMain.describeParts("", "alt", "content://x/1", "image/png", false)!!.has("uri"))
        assertNull(ClipHelperMain.describeParts("", "a".repeat(ClipLimits.MAX_TEXT_CHARS + 1), null, null, false))
        assertTrue(ClipHelperMain.describeParts("", "a".repeat(ClipLimits.MAX_TEXT_CHARS), null, null, false) != null)
        assertNull(ClipHelperMain.describeParts("", "", null, null, false))
        assertNull(ClipHelperMain.describeParts("", null, "content://x/1", null, false))
    }

    @Test
    fun ourOwnClipsAndRepeatsDoNotGoBack() {
        val f = ClipFilter(repeatMs = 3_000)
        assertEquals(ClipFilter.Out.Skip("ours"), f.decide(text("do pc", label = ClipLimits.APP_LABEL), 0))
        val first = f.decide(text("copiado"), 0) as ClipFilter.Out.Text
        assertEquals("copiado", first.text)
        assertEquals(ClipLimits.shaHex("copiado"), first.hash)
        // The same text again (Android tells a change twice): nothing.
        assertEquals(ClipFilter.Out.Skip("repeat"), f.decide(text("copiado"), 5))
        // Text the computer put here (setClipboardText sets the hash first): not sent back.
        f.lastTextHash = ClipLimits.shaHex("do pc 2")
        assertEquals(ClipFilter.Out.Skip("repeat"), f.decide(text("do pc 2"), 10))
        assertTrue(f.decide(text("outro"), 20) is ClipFilter.Out.Text)
    }

    @Test
    fun anImageToldTwiceGoesOnce() {
        val f = ClipFilter(repeatMs = 3_000)
        val uri = "content://com.android.chrome.FileProvider/images/a.png"
        assertEquals(ClipFilter.Out.Image(uri, "image/png"), f.decide(image(uri), 1_000))
        assertEquals(ClipFilter.Out.Skip("repeat"), f.decide(image(uri), 1_008))
        // Copied again later: it goes.
        assertEquals(ClipFilter.Out.Image(uri, "image/png"), f.decide(image(uri), 9_000))
        assertTrue(f.decide(image("content://x/other"), 9_001) is ClipFilter.Out.Image)
        assertEquals(ClipFilter.Out.Skip("ours"), f.decide(image("content://x/mine", label = ClipLimits.APP_LABEL), 20_000))
    }

    @Test
    fun aClipFromTheComputerIsCheckedBeforeItIsApplied() {
        fun m(s: String) = JSONObject(s)
        assertEquals(RemoteClip.Text("oi", true), RemoteClip.parse(m("""{"t":"clip","kind":"text","text":"oi","secret":true}""")))
        assertEquals(RemoteClip.Text("oi", false), RemoteClip.parse(m("""{"t":"clip","text":"oi"}""")))
        assertNull(RemoteClip.parse(m("""{"t":"clip","kind":"text","text":""}""")))
        val big = JSONObject().put("kind", "text").put("text", "a".repeat(ClipLimits.MAX_TEXT_CHARS + 1))
        assertNull(RemoteClip.parse(big))
        assertEquals(RemoteClip.Image("image/png", "iVBO"), RemoteClip.parse(m("""{"kind":"image","mime":"image/png","data_b64":"iVBO"}""")))
        assertNull(RemoteClip.parse(m("""{"kind":"image","mime":"text/html","data_b64":"iVBO"}""")))
        assertNull(RemoteClip.parse(m("""{"kind":"image","mime":"image/png","data_b64":""}""")))
        val huge = JSONObject().put("kind", "image").put("mime", "image/png").put("data_b64", "A".repeat(ClipLimits.MAX_IMAGE_B64 + 1))
        assertNull(RemoteClip.parse(huge))
        assertNull(RemoteClip.parse(m("""{"kind":"file","data_b64":"iVBO"}""")))
        // Decoded bytes are checked too.
        assertNull(RemoteClip.decoded(ByteArray(0)))
        assertNull(RemoteClip.decoded(null))
        assertNull(RemoteClip.decoded(ByteArray(ClipLimits.MAX_IMAGE_BYTES + 1)))
        assertEquals(3, RemoteClip.decoded(byteArrayOf(1, 2, 3))!!.size)
    }

    @Test
    fun withoutShizukuTheAppWritesTheTextItself() {
        var own = 0
        assertTrue(RemoteClip.deliverText(viaShizuku = { true }, own = { own++; true }))
        assertEquals(0, own)
        assertTrue(RemoteClip.deliverText(viaShizuku = { false }, own = { own++; true }))
        assertEquals(1, own)
        assertFalse(RemoteClip.deliverText(viaShizuku = { false }, own = { own++; false }))
    }

    @Test
    fun imageBytesAreReadUpToTheLimit() {
        val bytes = ByteArray(200_000) { it.toByte() }
        assertArrayEquals(bytes, ClipLimits.readCapped(bytes.inputStream(), 200_000))
        assertNull(ClipLimits.readCapped(bytes.inputStream(), 199_999))
        assertArrayEquals(ByteArray(0), ClipLimits.readCapped(ByteArray(0).inputStream(), 10))
    }

    /** From the clipboard of the device to what would go out: a marked clip has no message. */
    @Test
    fun aSecretClipHasNoWayOut() {
        val f = ClipFilter()
        // Neither its text nor where its image is leaves the process that read it.
        val password = text("MARK-hunter2-f92", label = "KeePass", secret = true)
        assertEquals("""{"label":"KeePass","secret":true,"t":"clip"}""", sorted(password))
        val qr = ClipHelperMain.describeParts("", null, "content://x/qr", "image/png", true)!!
        assertEquals("""{"label":"","secret":true,"t":"clip"}""", sorted(qr))
        assertNull(ClipHelperMain.describeParts("", "", null, null, true))
        assertEquals(ClipFilter.Out.Secret, f.decide(password, 0))
        // Told twice by Android: one word to the person. Copied again later: another.
        assertEquals(ClipFilter.Out.Skip("repeat"), f.decide(password, 8))
        assertEquals(ClipFilter.Out.Secret, f.decide(qr, 9_000))
        // Ours, from the computer: no news.
        assertEquals(ClipFilter.Out.Skip("ours"), f.decide(text("x", label = ClipLimits.APP_LABEL, secret = true), 20_000))
        // And from a service of an older version, which still tells the text, there is no message.
        assertNull(LocalClip.text("MARK-hunter2-f92", "h", secret = true))
        assertNull(LocalClip.image("image/png", "iVBO", "h", secret = true))
        // What is no secret goes as before.
        val plain = LocalClip.text("olá", "h", secret = false)!!
        assertEquals("""{"hash":"h","kind":"text","secret":false,"t":"clip","text":"olá"}""", sorted(plain))
        val image = LocalClip.image("image/png", "iVBO", "h", secret = false)!!
        assertEquals("""{"data_b64":"iVBO","hash":"h","kind":"image","mime":"image/png","secret":false,"t":"clip"}""", sorted(image))
    }

    private fun sorted(o: JSONObject): String =
        o.keys().asSequence().sorted().joinToString(",", "{", "}") { "\"$it\":" + JSONObject.valueToString(o.get(it)) }

    @Test
    fun anImageIsMeasuredBeforeItIsDecoded() {
        assertTrue(RemoteClip.fits(8160, 6120))
        assertFalse(RemoteClip.fits(60_000, 60_000))
        assertFalse(RemoteClip.fits(Int.MAX_VALUE, Int.MAX_VALUE))
        // What BitmapFactory says of something that is no image.
        assertFalse(RemoteClip.fits(-1, -1))
        // A secret image would stay as a file of the app's.
        assertNull(RemoteClip.parse(JSONObject("""{"kind":"image","mime":"image/png","data_b64":"iVBO","secret":true}""")))
    }
}
