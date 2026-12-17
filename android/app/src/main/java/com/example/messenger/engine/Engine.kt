package com.example.messenger.engine

import android.content.Context
import android.net.ConnectivityManager
import android.net.Network
import android.os.SystemClock
import android.util.Base64
import com.example.messenger.BuildConfig
import java.io.File
import java.util.concurrent.TimeUnit
import java.util.concurrent.atomic.AtomicBoolean
import kotlin.random.Random
import kotlinx.coroutines.CompletableDeferred
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.channels.Channel
import kotlinx.coroutines.flow.MutableSharedFlow
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.SharedFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.withTimeoutOrNull
import okhttp3.OkHttpClient
import okhttp3.Request
import okhttp3.Response
import okhttp3.WebSocket
import okhttp3.WebSocketListener
import uniffi.messenger_ffi.Chat
import uniffi.messenger_ffi.Event
import uniffi.messenger_ffi.MessageView
import uniffi.messenger_ffi.Messenger
import uniffi.messenger_ffi.MessengerException
import uniffi.messenger_ffi.Offer
import uniffi.messenger_ffi.Output
import uniffi.messenger_ffi.Platform
import uniffi.messenger_ffi.Scanned

/**
 * The relay connection around the Rust core: one WebSocket, frames in, frames and events out.
 * The Kotlin twin of `cli/src/lib.rs`. Calls block on the database, so make them off the main thread.
 */
class Engine(context: Context) {
    private val messenger = Messenger.open(
        File(context.noBackupFilesDir, "messenger.db").path,
        DbKey.load(context),
        Base64.decode(BuildConfig.RELAY_KEY, Base64.DEFAULT),
    )
    // A connection can die without failing (a lift, a network switch): OkHttp pings every 20 s and
    // fails the socket when a pong doesn't come back, so the loop below reconnects.
    private val http = OkHttpClient.Builder().pingInterval(20, TimeUnit.SECONDS).build()
    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.IO)
    private var runner: Job? = null
    @Volatile private var socket: WebSocket? = null
    @Volatile private var heard = 0L
    /** A network change ends the wait between connection attempts. */
    private val reconnectNow = Channel<Unit>(Channel.CONFLATED)

    init {
        // A connection doesn't survive a switch of network (Wi-Fi to mobile data, a lift and back):
        // reconnect at once instead of after a missed pong and the backoff.
        val connectivity = context.getSystemService(ConnectivityManager::class.java)
        var current: Network? = connectivity.activeNetwork
        connectivity.registerDefaultNetworkCallback(object : ConnectivityManager.NetworkCallback() {
            override fun onAvailable(network: Network) {
                if (network != current) {
                    reconnectNow.trySend(Unit)
                    socket?.cancel()
                }
                current = network
            }

            override fun onLost(network: Network) {
                if (network == current) current = null
            }
        })
    }

    private val _online = MutableStateFlow(false)
    val online: StateFlow<Boolean> = _online
    private val _events = MutableSharedFlow<Event>(extraBufferCapacity = 64)
    val events: SharedFlow<Event> = _events

    /** Connects and answers the relay until [stop], reconnecting after about 1, 2, 4 … 30 s, or at once on a new network. */
    @Synchronized
    fun start() {
        if (runner?.isActive == true) return
        runner = scope.launch {
            var wait = 1_000L
            while (isActive) {
                val answered = AtomicBoolean(false)
                val closed = CompletableDeferred<Unit>()
                val request = Request.Builder().url(BuildConfig.RELAY_URL).build()
                val ws = http.newWebSocket(request, object : WebSocketListener() {
                    override fun onMessage(webSocket: WebSocket, text: String) {
                        heard = SystemClock.elapsedRealtime()
                        // A frame the core can't use is dropped; anything lost is re-sent by its sender.
                        val out = try {
                            messenger.handle(text, now())
                        } catch (e: MessengerException) {
                            return
                        }
                        if (!answered.getAndSet(true)) _online.value = true
                        send(out, webSocket)
                    }

                    override fun onClosing(webSocket: WebSocket, code: Int, reason: String) {
                        webSocket.close(1000, null)
                    }

                    override fun onClosed(webSocket: WebSocket, code: Int, reason: String) {
                        closed.complete(Unit)
                    }

                    override fun onFailure(webSocket: WebSocket, t: Throwable, response: Response?) {
                        closed.complete(Unit)
                    }
                })
                socket = ws
                try {
                    closed.await()
                } finally {
                    socket = null
                    ws.cancel()
                    _online.value = false
                }
                if (answered.get()) wait = 1_000L
                // 50–100 % of the wait, so phones don't all reconnect in the same second after a relay restart.
                val jittered = (wait * Random.nextDouble(0.5, 1.0)).toLong()
                val newNetwork = withTimeoutOrNull(jittered) { reconnectNow.receive() } != null
                wait = if (newNetwork) 1_000L else (wait * 2).coerceAtMost(30_000L)
            }
        }
    }

    @Synchronized
    fun stop() {
        runner?.cancel()
        runner = null
    }

    /** True once connected and nothing has come from the relay for [quietMs]. */
    fun isQuiet(quietMs: Long) = _online.value && SystemClock.elapsedRealtime() - heard > quietMs

    fun setWakeTarget(platform: Platform, token: String) = messenger.setWakeTarget(platform, token)

    fun chats(): List<Chat> = messenger.chats()

    fun startPairing(): Offer = messenger.startPairing().also { send(it.output) }

    fun scan(code: String): Scanned = messenger.scan(code, now()).also { send(it.output) }

    fun sendText(chat: Long, text: String) = send(messenger.sendText(chat, text, now()))

    /** The chat as shown on screen: its incoming messages count as read now. */
    fun openChat(chat: Long): List<MessageView> = messenger.openChat(chat, now()).also { send(it.output) }.messages

    fun leaveChat(chat: Long) = messenger.leaveChat(chat)

    fun deleteChat(chat: Long) = messenger.deleteChat(chat)

    fun renameChat(chat: Long, name: String) = messenger.renameChat(chat, name)

    fun purge() = messenger.purge(now())

    fun pending(): ULong = messenger.pending()

    /** Reports the events, sends the frames. Offline, frames are dropped: the outbox re-sends after the next challenge. */
    private fun send(out: Output, ws: WebSocket? = socket) {
        out.events.forEach { _events.tryEmit(it) }
        out.frames.forEach { ws?.send(it) }
    }

    private fun now(): ULong = (System.currentTimeMillis() / 1000).toULong()
}
