package com.example.messenger

import android.Manifest
import android.content.Context
import android.util.Base64
import androidx.lifecycle.Lifecycle
import androidx.lifecycle.ViewModelProvider
import androidx.test.core.app.ActivityScenario
import androidx.test.core.app.ApplicationProvider
import androidx.test.ext.junit.runners.AndroidJUnit4
import androidx.test.platform.app.InstrumentationRegistry
import com.example.messenger.ui.AppModel
import java.io.File
import java.security.SecureRandom
import kotlinx.coroutines.runBlocking
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import org.junit.Assert.assertFalse
import org.junit.Assert.assertTrue
import org.junit.Test
import org.junit.runner.RunWith
import uniffi.messenger_ffi.Messenger
import uniffi.messenger_ffi.MessengerException
import uniffi.messenger_ffi.Output

/**
 * A message that arrives while the app is away must not count as read (no receipt, no purge) until
 * the user comes back to the open chat. Needs the dev relay running (see README).
 */
@RunWith(AndroidJUnit4::class)
class ReadRuleTest {
    @Test
    fun aMessageFetchedWhileAwayIsStillThereWhenTheChatIsSeen() {
        val app = ApplicationProvider.getApplicationContext<MessengerApp>()
        InstrumentationRegistry.getInstrumentation().uiAutomation
            .grantRuntimePermission(app.packageName, Manifest.permission.POST_NOTIFICATIONS)
        ActivityScenario.launch(MainActivity::class.java).use { scenario ->
            lateinit var model: AppModel
            scenario.onActivity { model = ViewModelProvider(it)[AppModel::class.java] }
            waitFor("the app to connect") { model.online }

            val peer = Peer(app)
            Thread.sleep(500) // the peer's challenge
            val offer = app.engine.startPairing()
            val reply = peer.scan(offer.code)
            Thread.sleep(500) // the peer's hello reaches the app
            app.engine.scan(reply)
            waitFor("pairing") { offer.chat in model.paired }
            scenario.onActivity { model.show(offer.chat) }

            // The app leaves the screen and disconnects; the message comes in through a wake.
            scenario.moveToState(Lifecycle.State.CREATED)
            Thread.sleep(1_500) // past ProcessLifecycleOwner's 700 ms
            peer.say("are you there?")
            assertTrue("the wake fetched a message", runBlocking { app.fetch() })
            assertFalse("nobody has seen it yet, so no read receipt", peer.sawRead("are you there?"))

            scenario.moveToState(Lifecycle.State.RESUMED)
            waitFor("the message on screen") { model.messages.any { it.text == "are you there?" } }
            waitFor("the read receipt, now that it was seen") { peer.sawRead("are you there?") }

            peer.close()
            app.engine.deleteChat(offer.chat)
        }
    }

    private fun waitFor(what: String, condition: () -> Boolean) {
        val deadline = System.currentTimeMillis() + 15_000
        while (!condition()) {
            check(System.currentTimeMillis() < deadline) { "timed out waiting for $what" }
            Thread.sleep(100)
        }
    }
}

/** The other phone, inside the test: its own core and database, on the same relay. */
private class Peer(context: Context) : WebSocketListener() {
    private val core = Messenger.open(
        File(context.cacheDir, "peer-${System.nanoTime()}.db").path,
        ByteArray(32).also { SecureRandom().nextBytes(it) },
        Base64.decode(BuildConfig.RELAY_KEY, Base64.DEFAULT),
    )
    private val socket = OkHttpClient().newWebSocket(Request.Builder().url(BuildConfig.RELAY_URL).build(), this)
    private var chat = 0L

    override fun onMessage(webSocket: WebSocket, text: String) {
        val out = try {
            core.handle(text, now())
        } catch (e: MessengerException) {
            return
        }
        send(out)
    }

    fun scan(code: String): String {
        val scanned = core.scan(code, now())
        chat = scanned.chat
        send(scanned.output)
        return scanned.reply!!
    }

    fun say(text: String) = send(core.sendText(chat, text, now()))

    /** Whether the app has sent a read receipt for our message [text]. */
    fun sawRead(text: String) = core.openChat(chat, now()).messages.any { it.outgoing && it.text == text && it.readByPeer }

    fun close() = socket.close(1000, null)

    private fun send(out: Output) = out.frames.forEach { socket.send(it) }

    private fun now() = (System.currentTimeMillis() / 1000).toULong()
}
