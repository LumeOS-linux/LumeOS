package com.lume.connect.pair

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import android.util.Log
import com.lume.connect.connection.LumeSettings
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.flow.update
import org.json.JSONObject
import java.io.File
import java.io.FileOutputStream
import java.io.IOException
import java.nio.channels.FileChannel
import java.nio.file.StandardOpenOption
import java.security.GeneralSecurityException
import java.security.KeyStore
import java.security.MessageDigest
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/** What this device takes from its computer. */
enum class Standing {
    /** Paired before there were keys: commands as they always came, until the key does. */
    OLD,

    /** Only what is sealed with the pair's key. */
    KEYED,

    /** No command, by any way. */
    CLOSED,
}

/**
 * How this device stands with its computer, and the key of the two ([PairFormat]).
 *
 * It is decided once, by whoever asks first, whether the device is [Standing.OLD]: it had the
 * token already and the app was updated, not installed. That it was decided is written first, in
 * a file of its own, so there is no second time: from then on only the record says, and one that
 * is not there, does not open or is about another token or id is [Standing.CLOSED]. Nothing goes
 * back to [Standing.OLD].
 */
class PairRecord internal constructor(
    private val file: File,
    private val mark: Mark,
    private val tell: (String) -> Unit,
    private val facts: () -> Facts,
) {
    /** What the device has of its pairing. */
    internal class Facts(val id: String, val token: String, val updated: Boolean)

    /** The key that never leaves this device and seals the record. */
    internal interface Mark {
        /** False too when the Keystore did not answer: Android tells no difference. */
        fun exists(): Boolean
        fun create()
        fun seal(plain: ByteArray): ByteArray

        /** Null when it is not what this one sealed. */
        fun open(sealed: ByteArray): ByteArray?
    }

    private class Kept(val id: String, val token: String, val key: PairFormat.PairKey?) {
        val standing get() = if (key == null) Standing.OLD else Standing.KEYED
    }

    /** There since before the first decision, and never deleted. */
    private val decided = File(file.parentFile, file.name + ".decided")

    /** What the record said last; null for closed, and it is read again. */
    private var kept: Kept? = null

    /** Compared with what the device has now, each time: ask at every request, and keep no answer. */
    @Synchronized
    fun standing(): Standing = current()?.standing ?: Standing.CLOSED

    /** The key made for [use] from the pair's; null unless [Standing.KEYED]. */
    @Synchronized
    fun forUse(use: PairFormat.Use): ByteArray? = current()?.key?.forUse(use)

    /** There is a record, and the Keystore did not open it now: closed, but it may have a key. */
    @Synchronized
    internal fun unread(): Boolean = current() == null && file.exists() && !runCatching { mark.exists() }.getOrDefault(false)

    /** Told after what this device takes changed: a key came, or it closed. */
    @Volatile
    var onChange: () -> Unit = {}

    private val _changes = MutableStateFlow(0)

    /** Another number each time [onChange] is told. */
    val changes: StateFlow<Int> = _changes.asStateFlow()

    /** The pair's [key], agreed as [device]. Throws when it was not kept, and then nothing changed. */
    @Synchronized
    internal fun keep(device: String, key: PairFormat.PairKey) {
        current()
        val now = facts()
        if (now.id != device) throw IOException("agreed as another device")
        if (!decided.exists()) {
            if (!runCatching { mark.exists() }.getOrDefault(false)) throw IOException("not decided yet")
            // Android may leave a mark behind when the app is uninstalled. With it this one is
            // closed for good already, so that is what is written, and the mark is made anew:
            // unless it sealed a record, which must still open if this key is not kept.
            sayDecided()
            if (!file.exists()) mark.create()
        } else if (!mark.exists()) {
            // The one of before is gone: what it sealed does not open any more, and is written over.
            mark.create()
        }
        val next = Kept(now.id, digest(now.token), key)
        write(next)
        kept = next
        changed()
    }

    /** Closes at once, its key with it. A missing record is a closed one. */
    @Synchronized
    fun close() {
        kept = null
        if (file.exists() && !file.delete()) {
            // What cannot be deleted may still be emptied: it does not open either.
            runCatching { FileOutputStream(file).use { it.fd.sync() } }.onFailure { tell("the record is still there") }
        }
        syncFolder()
        changed()
    }

    /** It has changed already: who is told must not make it look as if it had not. */
    private fun changed() {
        _changes.update { it + 1 }
        runCatching { onChange() }.onFailure { tell("somebody was not told of the change: $it") }
    }

    private fun current(): Kept? {
        val now = facts()
        // No answer from the Keystore is no decision, and nothing is let in meanwhile.
        val k = kept ?: runCatching { if (decided.exists() || file.exists() || mark.exists()) read() else decide(now) }
            .onFailure { tell("closed: ${it.javaClass.simpleName}") }
            .getOrNull()
        if (k != null && (k.id != now.id || k.token != digest(now.token))) {
            close()
            return null
        }
        kept = k
        return k
    }

    private fun decide(now: Facts): Kept? {
        sayDecided()
        mark.create()
        if (now.token.isBlank() || !now.updated) return null
        return Kept(now.id, digest(now.token), null).also(::write)
    }

    private fun sayDecided() {
        FileOutputStream(decided).use { it.fd.sync() }
        syncFolder()
    }

    private fun read(): Kept? {
        if (!file.exists()) return null
        val said = JSONObject(String(mark.open(file.readBytes()) ?: return null, Charsets.UTF_8))
        if (said.getInt("v") != VERSION) return null
        val key = when (said.getString("state")) {
            "old" -> null
            "keyed" -> PairFormat.PairKey(unhex(said.getString("key")))
            else -> return null
        }
        return Kept(said.getString("id"), said.getString("token"), key)
    }

    private fun write(k: Kept) {
        val said = JSONObject().put("v", VERSION).put("id", k.id).put("token", k.token)
            .put("state", if (k.key == null) "old" else "keyed")
        k.key?.let { said.put("key", hex(it.bytes)) }
        val sealed = mark.seal(said.toString().toByteArray(Charsets.UTF_8))
        val tmp = File(file.parentFile, file.name + ".tmp")
        try {
            FileOutputStream(tmp).use {
                it.write(sealed)
                it.fd.sync()
            }
            if (!tmp.renameTo(file)) throw IOException("the record was not written")
        } finally {
            tmp.delete()
        }
        syncFolder()
    }

    /** So that a power cut does not bring back what was there before. */
    private fun syncFolder() {
        runCatching { FileChannel.open(file.parentFile!!.toPath(), StandardOpenOption.READ).use { it.force(true) } }
            .onFailure { tell("the folder was not synced: ${it.javaClass.simpleName}") }
    }

    companion object {
        private const val TAG = "LumePair"
        private const val VERSION = 1
        private var one: PairRecord? = null

        /** The app's only one. Of no [com.lume.connect.LumeApp]: Android makes providers before it. */
        @Synchronized
        fun of(context: Context): PairRecord = one ?: run {
            val c = context.applicationContext ?: context
            val settings = LumeSettings(c)
            PairRecord(File(c.noBackupFilesDir, "pair"), KeystoreMark("lume_pair"), { Log.e(TAG, it) }) {
                val cfg = settings.load()
                val app = c.packageManager.getPackageInfo(c.packageName, 0)
                Facts(cfg.deviceId, cfg.token, app.firstInstallTime != app.lastUpdateTime)
            }.also { one = it }
        }

        private fun hex(b: ByteArray) = b.joinToString("") { "%02x".format(it) }

        private fun unhex(s: String): ByteArray {
            require(s.length % 2 == 0)
            return ByteArray(s.length / 2) { s.substring(it * 2, it * 2 + 2).toInt(16).toByte() }
        }

        private fun digest(token: String) =
            hex(MessageDigest.getInstance("SHA-256").digest(token.toByteArray(Charsets.UTF_8)))
    }
}

/** Not bound to the lock screen: commands come with the device locked too. */
private class KeystoreMark(private val alias: String) : PairRecord.Mark {
    private fun store() = KeyStore.getInstance(STORE).apply { load(null) }

    private fun key() = store().getKey(alias, null) as? SecretKey ?: throw IOException("no key of that name")

    override fun exists() = store().containsAlias(alias)

    override fun create() {
        KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, STORE).run {
            init(
                KeyGenParameterSpec.Builder(alias, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
                    .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
                    .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
                    .setKeySize(256)
                    .build()
            )
            generateKey()
        }
    }

    override fun seal(plain: ByteArray): ByteArray = Cipher.getInstance(MODE).run {
        init(Cipher.ENCRYPT_MODE, key())
        val sealed = doFinal(plain)
        check(iv.size == IV_LEN)
        iv + sealed
    }

    override fun open(sealed: ByteArray): ByteArray? {
        if (sealed.size < IV_LEN + 16) return null
        return try {
            Cipher.getInstance(MODE).run {
                init(Cipher.DECRYPT_MODE, key(), GCMParameterSpec(128, sealed, 0, IV_LEN))
                doFinal(sealed, IV_LEN, sealed.size - IV_LEN)
            }
        } catch (_: GeneralSecurityException) {
            null
        }
    }

    private companion object {
        const val STORE = "AndroidKeyStore"
        const val MODE = "AES/GCM/NoPadding"
        const val IV_LEN = 12
    }
}
