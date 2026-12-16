package com.example.messenger

import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import kotlinx.coroutines.runBlocking

/** Debug builds: `adb shell am broadcast -n com.example.messenger/.DebugWake` does what an FCM wake does. */
class DebugWake : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        val app = context.applicationContext as MessengerApp
        val pending = goAsync()
        Thread {
            if (runBlocking { app.fetch() }) app.notifyNewMessage()
            pending.finish()
        }.start()
    }
}
