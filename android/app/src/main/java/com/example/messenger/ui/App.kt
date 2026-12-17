package com.example.messenger.ui

import androidx.compose.animation.ContentTransform
import androidx.compose.animation.slideInHorizontally
import androidx.compose.animation.slideOutHorizontally
import androidx.compose.animation.togetherWith
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.runtime.Composable
import androidx.compose.ui.res.stringResource
import androidx.navigation3.runtime.NavEntry
import androidx.navigation3.ui.NavDisplay
import com.example.messenger.R
import com.example.messenger.ui.chat.ChatScreen
import com.example.messenger.ui.chats.ChatList
import com.example.messenger.ui.pairing.PairSheet

/** The screens under the pairing sheet: the chat list, and on top of it the open chat. */
private data object ChatListKey
private data class ChatKey(val id: Long)

@Composable
fun App(model: AppModel) {
    // Like iOS: a chat slides in from the right over the list, and the back gesture drags it away.
    NavDisplay(
        backStack = listOfNotNull(ChatListKey, model.shown?.let(::ChatKey)),
        onBack = { model.hide() },
        transitionSpec = { slideInHorizontally { it } togetherWith slideOutHorizontally { -it / 3 } },
        popTransitionSpec = { slideBack() },
        predictivePopTransitionSpec = { slideBack() },
        entryProvider = { key ->
            NavEntry<Any>(key) {
                if (key is ChatKey) ChatScreen(model, model.chats.firstOrNull { it.id == key.id }) else ChatList(model)
            }
        },
    )
    model.pairing?.let { PairSheet(model, it) }
    model.problem?.let { problem ->
        AlertDialog(
            onDismissRequest = { model.problem = null },
            confirmButton = { TextButton(onClick = { model.problem = null }) { Text(stringResource(R.string.ok)) } },
            title = { Text(stringResource(R.string.error_title)) },
            text = { Text(problem) },
        )
    }
}

/** Back to the list: the chat slides off to the right, above the list coming back from the left. */
private fun slideBack(): ContentTransform =
    (slideInHorizontally { -it / 3 } togetherWith slideOutHorizontally { it }).apply { targetContentZIndex = -1f }
