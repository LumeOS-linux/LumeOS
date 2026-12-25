package com.lume.connect.pair

import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNull
import org.junit.Assert.assertThrows
import org.junit.Assert.assertTrue
import org.junit.Rule
import org.junit.Test
import org.junit.rules.TemporaryFolder
import java.io.File
import java.io.IOException
import java.security.GeneralSecurityException
import java.security.SecureRandom
import java.util.concurrent.atomic.AtomicInteger
import javax.crypto.Cipher
import javax.crypto.spec.GCMParameterSpec
import javax.crypto.spec.SecretKeySpec
import kotlin.concurrent.thread

class PairRecordTest {
    @get:Rule
    val tmp = TemporaryFolder()

    /** The Keystore of one device. */
    private class Store : PairRecord.Mark {
        @Volatile var key: ByteArray? = null
        @Volatile var silent = false

        /** What Android's does when it cannot answer: there is no such key. */
        @Volatile var lying = false
        val made = AtomicInteger()

        private fun answer() {
            if (silent) throw IllegalStateException("no Keystore")
        }

        override fun exists(): Boolean {
            answer()
            return key != null && !lying
        }

        override fun create() {
            answer()
            made.incrementAndGet()
            key = ByteArray(32).also(SecureRandom()::nextBytes)
        }

        private fun cipher(mode: Int, iv: ByteArray) = Cipher.getInstance("AES/GCM/NoPadding").apply {
            answer()
            if (lying || key == null) throw IOException("no key of that name")
            init(mode, SecretKeySpec(key, "AES"), GCMParameterSpec(128, iv))
        }

        override fun seal(plain: ByteArray): ByteArray {
            val iv = ByteArray(12).also(SecureRandom()::nextBytes)
            return iv + cipher(Cipher.ENCRYPT_MODE, iv).doFinal(plain)
        }

        override fun open(sealed: ByteArray): ByteArray? = try {
            cipher(Cipher.DECRYPT_MODE, sealed.copyOf(12)).doFinal(sealed, 12, sealed.size - 12)
        } catch (_: GeneralSecurityException) {
            null
        } catch (_: IllegalArgumentException) {
            null
        }
    }

    private val store = Store()
    private var id = "s22"
    private var token = "tok"
    private var updated = true
    private val file by lazy { File(tmp.root, "pair") }
    private val decided by lazy { File(tmp.root, "pair.decided") }
    private val key = PairFormat.PairKey(ByteArray(32) { 7 })

    /** Another device, new. */
    private fun forget() {
        store.key = null
        file.delete()
        decided.delete()
    }

    /** The app started again. */
    private fun start(mark: PairRecord.Mark = store) = PairRecord(file, mark, {}) { PairRecord.Facts(id, token, updated) }

    private fun assertStands(s: Standing, r: PairRecord) {
        assertEquals(s, r.standing())
        assertEquals("after a restart", s, start().standing())
    }

    @Test
    fun onlyAnUpdatedAppWithATokenIsOld() {
        assertStands(Standing.OLD, start())
        assertEquals(1, store.made.get())
    }

    @Test
    fun anInstalledAppIsClosedAndStaysSo() {
        updated = false
        token = ""
        assertStands(Standing.CLOSED, start())
        // Provisioned, and updated later: it was decided already.
        token = "tok"
        updated = true
        assertStands(Standing.CLOSED, start())
    }

    @Test
    fun aTokenWithoutTheUpdateOrTheUpdateWithoutATokenIsClosed() {
        updated = false
        assertStands(Standing.CLOSED, start())
        forget()
        updated = true
        token = ""
        assertStands(Standing.CLOSED, start())
    }

    @Test
    fun droppedBetweenTheMarkAndTheRecordIsClosed() {
        for (before in listOf<() -> Unit>({ decided.createNewFile() }, { decided.createNewFile(); store.create() }, { store.create() })) {
            forget()
            before()
            assertStands(Standing.CLOSED, start())
        }
        // The same when the record could not be written.
        forget()
        File(tmp.root, "pair.tmp/x").mkdirs()
        assertEquals(Standing.CLOSED, start().standing())
        File(tmp.root, "pair.tmp").deleteRecursively()
        assertStands(Standing.CLOSED, start())
    }

    @Test
    fun withoutAPlaceToSayItWasDecidedNothingIs() {
        val r = PairRecord(File(tmp.root, "none/pair"), store, {}) { PairRecord.Facts(id, token, updated) }
        assertEquals(Standing.CLOSED, r.standing())
        assertEquals(0, store.made.get())
    }

    /** `containsAlias` says no when the Keystore does not answer, and when the key is gone. */
    @Test
    fun aKeystoreThatSaysThereIsNoKeyMakesNothingOldAndLosesNothing() {
        for (was in Standing.entries) {
            forget()
            val r = start()
            assertEquals(Standing.OLD, r.standing())
            if (was == Standing.KEYED) r.keep("s22", key)
            if (was == Standing.CLOSED) r.close()
            val made = store.made.get()
            val before = if (file.exists()) file.readBytes() else null

            store.lying = true
            val again = start()
            repeat(2) { assertEquals("$was", Standing.CLOSED, again.standing()) }
            assertNull(again.forUse(PairFormat.Use.EXEC))
            store.lying = false
            assertArrayEquals("$was", before, if (file.exists()) file.readBytes() else null)
            assertEquals("and as it was when it answers", was, again.standing())
            assertStands(was, again)

            // Gone for good: closed until the cable, which makes another.
            store.key = null
            assertStands(Standing.CLOSED, start())
            assertEquals(made, store.made.get())
            start().keep("s22", key)
            assertStands(Standing.KEYED, start())
        }
    }

    @Test
    fun aRecordThatIsGoneOrDoesNotOpenIsClosed() {
        for (keyed in listOf(false, true)) {
            for (spoil in listOf<(File) -> Unit>(
                { it.delete() },
                { it.writeBytes(ByteArray(0)) },
                { it.writeBytes(ByteArray(80)) },
                { f -> f.writeBytes(f.readBytes().also { it[20] = (it[20] + 1).toByte() }) },
                { f -> f.writeBytes(f.readBytes().copyOf(30)) },
            )) {
                forget()
                val r = start()
                assertEquals(Standing.OLD, r.standing())
                if (keyed) r.keep("s22", key)
                assertEquals(if (keyed) Standing.KEYED else Standing.OLD, start().standing())
                spoil(file)
                assertEquals(Standing.CLOSED, start().standing())
                assertEquals("and not decided again", Standing.CLOSED, start().standing())
            }
        }
    }

    @Test
    fun aRecordTakenToAnotherDeviceDoesNotOpen() {
        start().run { standing(); keep("s22", key) }
        val other = Store().apply { create() }
        val r = start(other)
        assertEquals(Standing.CLOSED, r.standing())
        assertNull(r.forUse(PairFormat.Use.EXEC))
    }

    @Test
    fun anotherTokenOrAnotherIdCloses() {
        for (keyed in listOf(false, true)) for (change in listOf({ token = "new" }, { id = "other" })) {
            forget()
            id = "s22"
            token = "tok"
            val r = start()
            assertEquals(Standing.OLD, r.standing())
            if (keyed) r.keep("s22", key)
            change()
            assertStands(Standing.CLOSED, r)
            // And it does not come back with them.
            id = "s22"
            token = "tok"
            assertStands(Standing.CLOSED, r)
        }
    }

    @Test
    fun theKeyIsKeptAndOnlyLentForAUse() {
        val r = start()
        assertNull(r.forUse(PairFormat.Use.EXEC))
        r.keep("s22", key)
        assertStands(Standing.KEYED, r)
        for (it in listOf(r, start())) {
            assertArrayEquals(key.forUse(PairFormat.Use.UNIVERSAL), it.forUse(PairFormat.Use.UNIVERSAL))
        }
        val raw = String(file.readBytes(), Charsets.ISO_8859_1)
        assertFalse(raw.contains("07".repeat(32)) || raw.contains("tok") || raw.contains("s22"))
        assertEquals("nothing left beside it", listOf("pair", "pair.decided"), tmp.root.list()!!.sorted())
    }

    @Test
    fun aClosedDeviceTakesAKeyAndNeverIsOldAgain() {
        val r = start()
        r.standing()
        r.close()
        assertStands(Standing.CLOSED, r)
        r.keep("s22", key)
        assertStands(Standing.KEYED, r)
        r.close()
        assertStands(Standing.CLOSED, r)
        assertNull(r.forUse(PairFormat.Use.EXEC))
    }

    @Test
    fun aMarkLeftByTheAppOfBeforeStillLetsAKeyIn() {
        store.create()
        val left = store.key!!
        val r = start()
        assertStands(Standing.CLOSED, r)
        assertFalse(decided.exists())
        r.keep("s22", PairFormat.PairKey(ByteArray(32) { 7 }))
        assertStands(Standing.KEYED, r)
        assertTrue(decided.exists())
        assertFalse("sealed by one of its own", left.contentEquals(store.key!!))
        r.close()
        assertStands(Standing.CLOSED, r)
    }

    @Test
    fun aKeyIsKeptWhateverHappensToWhoIsTold() {
        val r = start()
        r.onChange = { throw IllegalStateException("busy") }
        r.keep("s22", PairFormat.PairKey(ByteArray(32) { 7 }))
        assertStands(Standing.KEYED, r)
        r.close()
        assertStands(Standing.CLOSED, r)
    }

    @Test
    fun aRecordFromBeforeTheDecisionWasWrittenOutlivesAKeyNotKept() {
        val r = start()
        r.keep("s22", key)
        decided.delete()
        val again = start()
        assertEquals(Standing.KEYED, again.standing())
        val inTheWay = File(tmp.root, "pair.tmp").also { it.mkdir() }
        assertThrows(IOException::class.java) { again.keep("s22", PairFormat.PairKey(ByteArray(32) { 8 })) }
        inTheWay.delete()
        assertStands(Standing.KEYED, again)
        assertArrayEquals(key.forUse(PairFormat.Use.EXEC), start().forUse(PairFormat.Use.EXEC))
    }

    @Test
    fun aKeyThatWasNotKeptChangesNothing() {
        val r = start()
        assertThrows(IOException::class.java) { r.keep("other", key) }
        // What it would be written to first is a folder with something in it.
        File(tmp.root, "pair.tmp/x").mkdirs()
        assertThrows(IOException::class.java) { r.keep("s22", key) }
        assertStands(Standing.OLD, r)
    }

    @Test
    fun aKeystoreThatDoesNotAnswerLetsNothingInAndDecidesNothing() {
        store.silent = true
        val r = start()
        assertEquals(Standing.CLOSED, r.standing())
        assertThrows(IOException::class.java) { r.keep("s22", key) }
        assertFalse(file.exists() || decided.exists())
        store.silent = false
        assertStands(Standing.OLD, r)
    }

    @Test
    fun whoeverComesFirstDecidesForAll() {
        val r = start()
        val said = java.util.Collections.synchronizedList(mutableListOf<Standing>())
        List(8) { thread { said.add(r.standing()) } }.forEach { it.join() }
        assertEquals(List(8) { Standing.OLD }, said.toList())
        assertEquals(1, store.made.get())
        assertTrue(file.exists())
    }
}
