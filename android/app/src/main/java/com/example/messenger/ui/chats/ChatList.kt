package com.example.messenger.ui.chats

import androidx.compose.foundation.background
import androidx.compose.foundation.isSystemInDarkTheme
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.PaddingValues
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.itemsIndexed
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Badge
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LargeTopAppBar
import androidx.compose.material3.ListItem
import androidx.compose.material3.ListItemDefaults
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SwipeToDismissBox
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBarDefaults
import androidx.compose.material3.rememberSwipeToDismissBoxState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.input.nestedscroll.nestedScroll
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import com.example.messenger.R
import com.example.messenger.ui.AppModel
import com.example.messenger.ui.PairMode
import kotlinx.coroutines.launch
import uniffi.messenger_ffi.Chat

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ChatList(model: AppModel) {
    var deleting by remember { mutableStateOf<Chat?>(null) }
    val scope = rememberCoroutineScope()
    // Like iOS: a large "Chats" title that shrinks into the bar as the list scrolls.
    val titleScroll = TopAppBarDefaults.exitUntilCollapsedScrollBehavior()
    // Like an iOS grouped list: rows on a rounded card that stands out from the page, by day and by night.
    val dark = isSystemInDarkTheme()
    val page = if (dark) MaterialTheme.colorScheme.surface else MaterialTheme.colorScheme.surfaceContainer
    val card = if (dark) MaterialTheme.colorScheme.surfaceContainerHigh else MaterialTheme.colorScheme.surfaceContainerLowest
    Scaffold(
        modifier = Modifier.nestedScroll(titleScroll.nestedScrollConnection),
        containerColor = page,
        topBar = {
            LargeTopAppBar(
                title = { Text(stringResource(R.string.chats_title)) },
                colors = TopAppBarDefaults.topAppBarColors(containerColor = page, scrolledContainerColor = page),
                scrollBehavior = titleScroll,
                actions = {
                    IconButton(onClick = { model.startPairing(PairMode.SCAN) }) {
                        Icon(
                            painterResource(R.drawable.qr_code_scanner),
                            contentDescription = stringResource(R.string.scan_a_code),
                            tint = MaterialTheme.colorScheme.primary,
                        )
                    }
                    IconButton(onClick = { model.startPairing(PairMode.SHOW) }) {
                        Icon(
                            painterResource(R.drawable.add),
                            contentDescription = stringResource(R.string.new_chat),
                            tint = MaterialTheme.colorScheme.primary,
                        )
                    }
                },
            )
        },
    ) { padding ->
        LazyColumn(Modifier.padding(padding).fillMaxSize(), contentPadding = PaddingValues(top = 8.dp, bottom = 16.dp)) {
            if (!model.online) {
                item {
                    Text(stringResource(R.string.connecting), Modifier.padding(16.dp), color = MaterialTheme.colorScheme.outline)
                }
            }
            itemsIndexed(model.chats, key = { _, chat -> chat.id }) { index, chat ->
                val last = index == model.chats.lastIndex
                val top = if (index == 0) 12.dp else 0.dp
                val bottom = if (last) 12.dp else 0.dp
                val swipe = rememberSwipeToDismissBoxState()
                Column(Modifier.padding(horizontal = 16.dp).clip(RoundedCornerShape(top, top, bottom, bottom)).background(card)) {
                    // Swiping left asks first, like a long press: a deleted chat can only come back by pairing again.
                    SwipeToDismissBox(
                        swipe,
                        enableDismissFromStartToEnd = false,
                        onDismiss = {
                            deleting = chat
                            scope.launch { swipe.reset() }
                        },
                        backgroundContent = {
                            Box(
                                Modifier.fillMaxSize().background(MaterialTheme.colorScheme.error).padding(horizontal = 20.dp),
                                contentAlignment = Alignment.CenterEnd,
                            ) { Text(stringResource(R.string.delete), color = MaterialTheme.colorScheme.onError) }
                        },
                    ) {
                        ListItem(
                            onClick = { model.show(chat.id) },
                            onLongClick = { deleting = chat },
                            onLongClickLabel = stringResource(R.string.delete),
                            supportingContent = when {
                                !chat.paired -> ({ Text(stringResource(R.string.waiting_for_other_phone)) })
                                chat.name != null -> ({ Text(chat.emoji) })
                                else -> null
                            },
                            trailingContent = {
                                Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                                    // A blue pill, like iOS: Material's default red reads as an error.
                                    if (chat.unread > 0u) {
                                        Badge(
                                            containerColor = MaterialTheme.colorScheme.primary,
                                            contentColor = MaterialTheme.colorScheme.onPrimary,
                                        ) { Text("${chat.unread}") }
                                    }
                                    Icon(painterResource(R.drawable.chevron_right), contentDescription = null, tint = MaterialTheme.colorScheme.outline)
                                }
                            },
                            colors = ListItemDefaults.colors(containerColor = card),
                        ) {
                            Text(chat.name ?: chat.emoji.ifEmpty { stringResource(R.string.new_chat) }, style = MaterialTheme.typography.titleLarge)
                        }
                    }
                    if (!last) HorizontalDivider(Modifier.padding(start = 16.dp))
                }
            }
            if (model.chats.isEmpty()) {
                item {
                    Column(
                        Modifier.fillMaxWidth().fillParentMaxHeight(0.75f).padding(32.dp),
                        verticalArrangement = Arrangement.spacedBy(12.dp, Alignment.CenterVertically),
                        horizontalAlignment = Alignment.CenterHorizontally,
                    ) {
                        Icon(painterResource(R.drawable.qr_code_scanner), contentDescription = null, Modifier.size(56.dp), tint = MaterialTheme.colorScheme.outline)
                        Text(stringResource(R.string.no_chats_title), style = MaterialTheme.typography.titleLarge)
                        Text(stringResource(R.string.no_chats_text), color = MaterialTheme.colorScheme.outline, textAlign = TextAlign.Center)
                    }
                }
            }
        }
    }
    deleting?.let { chat ->
        AlertDialog(
            onDismissRequest = { deleting = null },
            confirmButton = { TextButton(onClick = { model.delete(chat.id); deleting = null }) { Text(stringResource(R.string.delete)) } },
            dismissButton = { TextButton(onClick = { deleting = null }) { Text(stringResource(R.string.cancel)) } },
            title = { Text(stringResource(R.string.delete_chat_title)) },
            text = { Text(stringResource(R.string.delete_chat_text)) },
        )
    }
}
