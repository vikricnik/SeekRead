package com.example.messenger.engine

import android.content.Context
import android.security.keystore.KeyGenParameterSpec
import android.security.keystore.KeyProperties
import java.io.File
import java.io.FileOutputStream
import java.security.KeyStore
import java.security.SecureRandom
import javax.crypto.Cipher
import javax.crypto.KeyGenerator
import javax.crypto.SecretKey
import javax.crypto.spec.GCMParameterSpec

/**
 * The database key: 32 random bytes, kept on disk only wrapped by an AES key that never leaves
 * the Android Keystore. Lives in noBackupFilesDir, like the database.
 */
object DbKey {
    private const val ALIAS = "messenger-db"
    private const val IV_BYTES = 12

    fun load(context: Context): ByteArray {
        val file = File(context.noBackupFilesDir, "db.key")
        val wrapper = wrappingKey()
        if (file.exists()) {
            val stored = file.readBytes()
            val cipher = Cipher.getInstance("AES/GCM/NoPadding")
            cipher.init(Cipher.DECRYPT_MODE, wrapper, GCMParameterSpec(128, stored, 0, IV_BYTES))
            return cipher.doFinal(stored, IV_BYTES, stored.size - IV_BYTES)
        }
        val key = ByteArray(32).also { SecureRandom().nextBytes(it) }
        val cipher = Cipher.getInstance("AES/GCM/NoPadding")
        cipher.init(Cipher.ENCRYPT_MODE, wrapper)
        // Written whole and synced, then renamed: neither a crash nor a power cut may leave a key that
        // can't be read, while the database it opens is already on disk (SQLite syncs every commit).
        val partial = File(context.noBackupFilesDir, "db.key.tmp")
        FileOutputStream(partial).use {
            it.write(cipher.iv + cipher.doFinal(key))
            it.fd.sync()
        }
        check(partial.renameTo(file)) { "can't save the database key" }
        return key
    }

    private fun wrappingKey(): SecretKey {
        val keystore = KeyStore.getInstance("AndroidKeyStore").apply { load(null) }
        (keystore.getKey(ALIAS, null) as SecretKey?)?.let { return it }
        val spec = KeyGenParameterSpec.Builder(ALIAS, KeyProperties.PURPOSE_ENCRYPT or KeyProperties.PURPOSE_DECRYPT)
            .setBlockModes(KeyProperties.BLOCK_MODE_GCM)
            .setEncryptionPaddings(KeyProperties.ENCRYPTION_PADDING_NONE)
            .build()
        return KeyGenerator.getInstance(KeyProperties.KEY_ALGORITHM_AES, "AndroidKeyStore").run {
            init(spec)
            generateKey()
        }
    }
}
