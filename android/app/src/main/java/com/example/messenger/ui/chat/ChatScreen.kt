package com.example.messenger.ui.chat

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.wrapContentWidth
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.FilledIconButton
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.example.messenger.R
import com.example.messenger.ui.AppModel
import uniffi.messenger_ffi.Chat
import uniffi.messenger_ffi.MessageView

/** One chat. Messages on screen count as read; leaving deletes what was read. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ChatScreen(model: AppModel, chat: Chat?) {
    var draft by rememberSaveable { mutableStateOf("") }
    var renaming by remember { mutableStateOf(false) }
    // The messages stay on screen while it slides away, then go.
    DisposableEffect(Unit) { onDispose { model.forget() } }
    Scaffold(
        topBar = {
            TopAppBar(
                title = {
                    // The emoji stay in view under a nickname: they are the safety check.
                    Column {
                        Text(chat?.name ?: chat?.emoji.orEmpty())
                        if (chat?.name != null) Text(chat.emoji, style = MaterialTheme.typography.labelMedium)
                    }
                },
                navigationIcon = {
                    IconButton(onClick = { model.hide() }) {
                        // 36 dp instead of 24: closer to the size of iOS's back chevron.
                        Icon(
                            painterResource(R.drawable.chevron_left),
                            contentDescription = stringResource(R.string.back),
                            Modifier.size(36.dp),
                            tint = MaterialTheme.colorScheme.primary,
                        )
                    }
                },
                actions = { if (chat != null) TextButton(onClick = { renaming = true }) { Text(stringResource(R.string.rename)) } },
            )
        },
        bottomBar = {
            Row(
                Modifier.fillMaxWidth().navigationBarsPadding().imePadding().padding(8.dp),
                horizontalArrangement = Arrangement.spacedBy(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                // Rounded like iOS's; past 5 lines it scrolls instead of pushing the chat off screen.
                OutlinedTextField(
                    draft, { draft = it },
                    Modifier.weight(1f),
                    placeholder = { Text(stringResource(R.string.message_hint)) },
                    maxLines = 5,
                    shape = RoundedCornerShape(24.dp),
                )
                FilledIconButton(
                    onClick = {
                        chat?.let { model.send(it.id, draft.trim()) }
                        draft = ""
                    },
                    enabled = chat != null && draft.isNotBlank(),
                ) { Icon(painterResource(R.drawable.arrow_upward), contentDescription = stringResource(R.string.send)) }
            }
        },
    ) { padding ->
        if (model.messages.isEmpty()) {
            Box(Modifier.padding(padding).fillMaxSize(), contentAlignment = Alignment.Center) {
                Text(stringResource(R.string.messages_deleted_once_read), color = MaterialTheme.colorScheme.outline)
            }
        } else {
            LazyColumn(
                Modifier.padding(padding).fillMaxSize().padding(horizontal = 12.dp),
                reverseLayout = true,
                verticalArrangement = Arrangement.spacedBy(8.dp, Alignment.Bottom),
            ) {
                items(model.messages.asReversed(), key = { it.id }) { Bubble(it) }
            }
        }
    }
    if (renaming && chat != null) {
        var name by remember { mutableStateOf(chat.name.orEmpty()) }
        AlertDialog(
            onDismissRequest = { renaming = false },
            confirmButton = { TextButton(onClick = { model.rename(chat.id, name); renaming = false }) { Text(stringResource(R.string.save)) } },
            dismissButton = { TextButton(onClick = { renaming = false }) { Text(stringResource(R.string.cancel)) } },
            title = { Text(stringResource(R.string.rename_chat)) },
            text = {
                OutlinedTextField(
                    name, { name = it },
                    singleLine = true,
                    label = { Text(stringResource(R.string.name)) },
                    supportingText = { Text(stringResource(R.string.nickname_hint)) },
                )
            },
        )
    }
}

@Composable
private fun Bubble(message: MessageView) {
    val mine = message.outgoing
    Column(Modifier.fillMaxWidth(), horizontalAlignment = if (mine) Alignment.End else Alignment.Start) {
        // At most 3/4 of the width, so it's clear at a glance who said what.
        Surface(
            Modifier.fillMaxWidth(0.75f).wrapContentWidth(if (mine) Alignment.End else Alignment.Start),
            shape = RoundedCornerShape(16.dp),
            color = if (mine) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.surfaceVariant,
        ) {
            Text(message.text, Modifier.padding(horizontal = 12.dp, vertical = 8.dp))
        }
        if (mine) Text(stringResource(if (message.readByPeer) R.string.read else R.string.sent), style = MaterialTheme.typography.labelSmall)
    }
}
