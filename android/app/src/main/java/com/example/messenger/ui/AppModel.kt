package com.example.messenger.ui

import android.app.Application
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.setValue
import androidx.lifecycle.AndroidViewModel
import androidx.lifecycle.viewModelScope
import com.example.messenger.MessengerApp
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.launch
import kotlinx.coroutines.withContext
import uniffi.messenger_ffi.Chat
import uniffi.messenger_ffi.Event
import uniffi.messenger_ffi.MessageView
import uniffi.messenger_ffi.MessengerException
import uniffi.messenger_ffi.Offer
import uniffi.messenger_ffi.Scanned

enum class PairMode { SHOW, SCAN }

/** The pairing screen: SHOW starts with my code; either way a scan fills in [scanned]. */
data class Pairing(val mode: PairMode, val offer: Offer? = null, val scanned: Scanned? = null, val failure: String? = null)

class AppModel(app: Application) : AndroidViewModel(app) {
    private val engine = (app as MessengerApp).engine

    var chats by mutableStateOf(emptyList<Chat>()); private set
    var online by mutableStateOf(false); private set
    /** The chat on screen and its messages. Showing them marks them read. */
    var shown by mutableStateOf<Long?>(null); private set
    var messages by mutableStateOf(emptyList<MessageView>()); private set
    var paired by mutableStateOf(emptySet<Long>()); private set
    var pairing by mutableStateOf<Pairing?>(null); private set
    var problem by mutableStateOf<String?>(null)
    /** Set by the activity. Only a chat on a visible screen counts as read. */
    var onScreen = false

    init {
        viewModelScope.launch { engine.online.collect { online = it } }
        viewModelScope.launch {
            engine.events.collect { event ->
                if (event is Event.Paired) paired = paired + event.chat
                refresh()
            }
        }
    }

    fun refresh() = viewModelScope.launch {
        // Opening marks messages read: only while the screen is visible. In the background nobody sees
        // them, and the purge when the app leaves the front would delete them unseen.
        val chat = shown.takeIf { onScreen }
        try {
            val (list, opened) = withContext(Dispatchers.IO) { engine.chats() to chat?.let { engine.openChat(it) } }
            chats = list
            if (opened != null && shown == chat) messages = opened
        } catch (e: MessengerException) {
            problem = e.message
        }
    }

    fun show(chat: Long) {
        shown = chat
        messages = emptyList()
        refresh()
    }

    /** The chat left the screen: what was read in it is deleted now. */
    fun hide() {
        val chat = shown ?: return
        shown = null
        io { engine.leaveChat(chat) }
    }

    /** The chat screen has finished sliding away: its messages go from memory too. */
    fun forget() {
        if (shown == null) messages = emptyList()
    }

    fun send(chat: Long, text: String) = io { engine.sendText(chat, text) }

    fun delete(chat: Long) = io { engine.deleteChat(chat) }

    fun rename(chat: Long, name: String) = io { engine.renameChat(chat, name) }

    fun startPairing(mode: PairMode) {
        pairing = Pairing(mode)
        if (mode == PairMode.SHOW) viewModelScope.launch {
            try {
                val offer = withContext(Dispatchers.IO) { engine.startPairing() }
                pairing = pairing?.copy(offer = offer)
            } catch (e: MessengerException) {
                problem = e.message
            }
            refresh()
        }
    }

    /** A bad code is reported on the pairing screen, which keeps scanning. */
    fun scan(code: String) = viewModelScope.launch {
        try {
            val scanned = withContext(Dispatchers.IO) { engine.scan(code) }
            pairing = pairing?.copy(scanned = scanned, failure = null)
        } catch (e: MessengerException) {
            pairing = pairing?.copy(failure = e.message)
        }
        refresh()
    }

    /** A code nobody scanned back leaves no half-made chat behind. */
    fun closePairing() {
        val unanswered = pairing?.takeIf { it.scanned == null }?.offer
        pairing = null
        if (unanswered != null) delete(unanswered.chat) else refresh()
    }

    /** Runs [block] off the main thread, then refreshes; errors go to [problem]. */
    private fun io(block: () -> Unit) = viewModelScope.launch {
        try {
            withContext(Dispatchers.IO) { block() }
        } catch (e: MessengerException) {
            problem = e.message
        }
        refresh()
    }
}
