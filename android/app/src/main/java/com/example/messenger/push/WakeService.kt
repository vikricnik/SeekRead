package com.example.messenger.push

import com.example.messenger.MessengerApp
import com.google.firebase.messaging.FirebaseMessagingService
import com.google.firebase.messaging.RemoteMessage
import kotlinx.coroutines.runBlocking
import uniffi.messenger_ffi.Platform

/** FCM wakes. The push carries nothing: connect, take what is waiting, and say "New message" if anything came. */
class WakeService : FirebaseMessagingService() {
    private val app get() = application as MessengerApp

    // shortcut: firebase-messaging 26 deprecates this and getToken() for an opt-in register()/onRegistered
    // flow; they still work by default. Move over once that flow is tried with a real Firebase project.
    @Suppress("OVERRIDE_DEPRECATION")
    override fun onNewToken(token: String) = app.engine.setWakeTarget(Platform.FCM, token)

    // Runs on a background thread, with about 10 s to finish.
    override fun onMessageReceived(message: RemoteMessage) {
        if (runBlocking { app.fetch() }) app.notifyNewMessage()
    }
}
