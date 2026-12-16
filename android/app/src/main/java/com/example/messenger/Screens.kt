package com.example.messenger

import android.util.Log
import androidx.activity.compose.BackHandler
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.compose.foundation.Image
import androidx.compose.foundation.combinedClickable
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.imePadding
import androidx.compose.foundation.layout.navigationBarsPadding
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.lazy.LazyColumn
import androidx.compose.foundation.lazy.items
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.AlertDialog
import androidx.compose.material3.Badge
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.ListItem
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.Surface
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.TopAppBar
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.unit.dp
import com.google.zxing.BarcodeFormat
import com.journeyapps.barcodescanner.BarcodeEncoder
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import uniffi.messenger_ffi.Chat
import uniffi.messenger_ffi.MessageView

@Composable
fun App(model: AppModel) {
    val pairing = model.pairing
    val shown = model.shown
    when {
        pairing != null -> PairScreen(model, pairing)
        shown != null -> ChatScreen(model, model.chats.firstOrNull { it.id == shown })
        else -> ChatList(model)
    }
    model.problem?.let { problem ->
        AlertDialog(
            onDismissRequest = { model.problem = null },
            confirmButton = { TextButton(onClick = { model.problem = null }) { Text("OK") } },
            title = { Text("Something went wrong") },
            text = { Text(problem) },
        )
    }
}

@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ChatList(model: AppModel) {
    var deleting by remember { mutableStateOf<Chat?>(null) }
    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text("Chats") },
                actions = {
                    TextButton(onClick = { model.startPairing(PairMode.SCAN) }) { Text("Scan") }
                    TextButton(onClick = { model.startPairing(PairMode.SHOW) }) { Text("New chat") }
                },
            )
        },
    ) { padding ->
        LazyColumn(Modifier.padding(padding).fillMaxSize()) {
            if (!model.online) {
                item { Text("Connecting to the relay…", Modifier.padding(16.dp), color = MaterialTheme.colorScheme.outline) }
            }
            items(model.chats, key = { it.id }) { chat ->
                ListItem(
                    headlineContent = { Text(chat.emoji.ifEmpty { "New chat" }, style = MaterialTheme.typography.titleLarge) },
                    supportingContent = if (chat.paired) null else ({ Text("Waiting for the other phone") }),
                    trailingContent = if (chat.unread > 0u) ({ Badge { Text("${chat.unread}") } }) else null,
                    modifier = Modifier.combinedClickable(onClick = { model.show(chat.id) }, onLongClick = { deleting = chat }),
                )
            }
            if (model.chats.isEmpty()) {
                item { Text("No chats yet. Meet in person: one of you shows a code, the other scans it.", Modifier.padding(24.dp)) }
            }
        }
    }
    deleting?.let { chat ->
        AlertDialog(
            onDismissRequest = { deleting = null },
            confirmButton = { TextButton(onClick = { model.delete(chat.id); deleting = null }) { Text("Delete") } },
            dismissButton = { TextButton(onClick = { deleting = null }) { Text("Cancel") } },
            title = { Text("Delete this chat?") },
            text = { Text("Its messages and keys go, and this contact can't reach you any more.") },
        )
    }
}

/** One chat. Messages on screen count as read; leaving deletes what was read. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun ChatScreen(model: AppModel, chat: Chat?) {
    var draft by rememberSaveable { mutableStateOf("") }
    BackHandler { model.hide() }
    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(chat?.emoji.orEmpty()) },
                navigationIcon = { TextButton(onClick = { model.hide() }) { Text("Back") } },
            )
        },
        bottomBar = {
            Row(
                Modifier.fillMaxWidth().navigationBarsPadding().imePadding().padding(8.dp),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                OutlinedTextField(draft, { draft = it }, Modifier.weight(1f), placeholder = { Text("Message") })
                TextButton(
                    onClick = {
                        chat?.let { model.send(it.id, draft.trim()) }
                        draft = ""
                    },
                    enabled = chat != null && draft.isNotBlank(),
                ) { Text("Send") }
            }
        },
    ) { padding ->
        if (model.messages.isEmpty()) {
            Box(Modifier.padding(padding).fillMaxSize(), contentAlignment = Alignment.Center) {
                Text("Messages are deleted once they're read.", color = MaterialTheme.colorScheme.outline)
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
}

@Composable
fun Bubble(message: MessageView) {
    val mine = message.outgoing
    Column(Modifier.fillMaxWidth(), horizontalAlignment = if (mine) Alignment.End else Alignment.Start) {
        Surface(
            shape = RoundedCornerShape(16.dp),
            color = if (mine) MaterialTheme.colorScheme.primary else MaterialTheme.colorScheme.surfaceVariant,
        ) {
            Text(message.text, Modifier.padding(horizontal = 12.dp, vertical = 8.dp))
        }
        if (mine) Text(if (message.readByPeer) "✓✓ Read" else "✓ Sent", style = MaterialTheme.typography.labelSmall)
    }
}

/** Pairing in person. SHOW: show my code, then scan theirs. SCAN: scan theirs, then show mine. */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PairScreen(model: AppModel, pairing: Pairing) {
    val camera = rememberLauncherForActivityResult(ScanContract()) { result -> result.contents?.let { model.scan(it) } }
    val scan = {
        camera.launch(
            ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE).setPrompt("Scan their code")
                .setBeepEnabled(false).setOrientationLocked(false),
        )
    }
    BackHandler { model.closePairing() }
    Scaffold(
        topBar = {
            TopAppBar(
                title = { Text(if (pairing.mode == PairMode.SHOW) "New chat" else "Scan a code") },
                navigationIcon = {
                    TextButton(onClick = { model.closePairing() }) { Text(if (pairing.scanned == null) "Cancel" else "Done") }
                },
            )
        },
    ) { padding ->
        Column(
            Modifier.padding(padding).fillMaxSize().verticalScroll(rememberScrollState()).padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            val scanned = pairing.scanned
            if (scanned == null) pairing.failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            when {
                scanned != null -> {
                    scanned.reply?.let {
                        Qr(it)
                        Text("Let them scan this code.")
                    }
                    Text(scanned.emoji, style = MaterialTheme.typography.displaySmall)
                    Text("Both phones must show these emoji.", style = MaterialTheme.typography.titleMedium)
                    if (scanned.chat in model.paired) {
                        Text("✓ Paired", color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.titleMedium)
                    } else {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            CircularProgressIndicator(Modifier.size(20.dp))
                            Text("Waiting for the other phone…")
                        }
                    }
                }
                pairing.mode == PairMode.SHOW -> {
                    val offer = pairing.offer
                    if (offer == null) {
                        CircularProgressIndicator()
                    } else {
                        Qr(offer.code)
                        Text("Let them scan this, then scan theirs.")
                        Button(onClick = scan) { Text("Scan their code") }
                    }
                }
                else -> Button(onClick = scan) { Text("Scan their code") }
            }
            if (BuildConfig.DEBUG && scanned == null) DebugCode(model)
        }
    }
}

/** Debug builds: type or paste a code, since the emulator's camera can't see another screen. */
@Composable
fun DebugCode(model: AppModel) {
    var code by remember { mutableStateOf("") }
    OutlinedTextField(code, { code = it }, Modifier.fillMaxWidth(), label = { Text("Code (debug)") }, singleLine = true)
    Button(onClick = { model.scan(code) }, enabled = code.isNotBlank()) { Text("Use code") }
}

@Composable
fun Qr(code: String) {
    if (BuildConfig.DEBUG) LaunchedEffect(code) { Log.i("Messenger", "pairing code: $code") } // for adb logcat
    val bitmap = remember(code) { BarcodeEncoder().encodeBitmap(code, BarcodeFormat.QR_CODE, 720, 720).asImageBitmap() }
    Image(bitmap, "Pairing code", Modifier.fillMaxWidth().aspectRatio(1f), filterQuality = FilterQuality.None)
}
