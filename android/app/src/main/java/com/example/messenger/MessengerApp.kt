package com.example.messenger

import android.Manifest
import android.app.Application
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.lifecycle.DefaultLifecycleObserver
import androidx.lifecycle.LifecycleOwner
import androidx.lifecycle.ProcessLifecycleOwner
import com.example.messenger.engine.Engine
import com.google.firebase.FirebaseApp
import com.google.firebase.messaging.FirebaseMessaging
import java.util.concurrent.atomic.AtomicBoolean
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.CoroutineStart
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancelAndJoin
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import kotlinx.coroutines.withTimeoutOrNull
import uniffi.messenger_ffi.Event
import uniffi.messenger_ffi.Platform

/** Owns the engine for the whole process: connects it while the app is in front, and for wake pushes. */
class MessengerApp : Application(), DefaultLifecycleObserver {
    lateinit var engine: Engine
        private set

    // One at a time, in order: coming to the front waits for leaving it to finish or cancel.
    private val serial = Dispatchers.IO.limitedParallelism(1)
    private val lifecycle = CoroutineScope(SupervisorJob() + serial)
    private var leaving: Job? = null
    @Volatile private var inFront = false

    override fun onCreate() {
        super<Application>.onCreate()
        engine = Engine(this)
        // What was read before the app was last closed. Coming back from the background doesn't
        // purge: leaving already did, and a purge now could delete messages already on screen.
        lifecycle.launch { engine.purge() }
        if (FirebaseApp.getApps(this).isNotEmpty()) {
            @Suppress("DEPRECATION") // see WakeService.onNewToken
            val token = FirebaseMessaging.getInstance().token
            token.addOnSuccessListener { token ->
                lifecycle.launch { engine.setWakeTarget(Platform.FCM, token) }
            }
        } else if (BuildConfig.DEBUG) {
            // No google-services.json: a dev ticket, which the relay just prints.
            lifecycle.launch { engine.setWakeTarget(Platform.DEV, "android-emulator") }
        }
        ProcessLifecycleOwner.get().lifecycle.addObserver(this)
    }

    /** The app came to the front: connect. */
    override fun onStart(owner: LifecycleOwner) {
        inFront = true
        val previous = leaving
        lifecycle.launch {
            previous?.cancelAndJoin()
            engine.start()
        }
    }

    /** The app left the front: read messages go; stay connected while messages wait for the other phone (25 s at most). */
    override fun onStop(owner: LifecycleOwner) {
        inFront = false
        leaving = lifecycle.launch {
            engine.purge()
            withTimeoutOrNull(25_000) { while (engine.pending() > 0u) delay(1_000) }
            engine.stop()
        }
    }

    /**
     * A wake push's job: unless the app is in front (and so already connected), connect, take what
     * is waiting until 2 s pass quietly (10 s at most), and disconnect. True if a message arrived.
     */
    suspend fun fetch(): Boolean {
        if (inFront) return false
        val arrived = AtomicBoolean(false)
        val listening = lifecycle.launch(start = CoroutineStart.UNDISPATCHED) {
            engine.events.collect { if (it is Event.Message) arrived.set(true) }
        }
        engine.start()
        withTimeoutOrNull(10_000) { while (!engine.isQuiet(2_000)) delay(250) }
        listening.cancel()
        withContext(serial) { if (!inFront) engine.stop() } // in step with onStart
        return arrived.get()
    }

    /** The one notification the design allows: fixed text, no sender, no chat, no content. */
    fun notifyNewMessage() {
        val allowed = Build.VERSION.SDK_INT < 33 ||
            checkSelfPermission(Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED
        if (!allowed) return
        val manager = getSystemService(NotificationManager::class.java)
        manager.createNotificationChannel(NotificationChannel("messages", getString(R.string.channel_messages), NotificationManager.IMPORTANCE_HIGH))
        val open = PendingIntent.getActivity(this, 0, Intent(this, MainActivity::class.java), PendingIntent.FLAG_IMMUTABLE)
        val notification = Notification.Builder(this, "messages")
            .setSmallIcon(android.R.drawable.ic_dialog_email)
            .setContentTitle(getString(R.string.new_message))
            .setContentIntent(open)
            .setAutoCancel(true)
            .build()
        manager.notify(1, notification) // one at a time, like the iOS collapse ID
    }
}
