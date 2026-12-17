package com.example.messenger.ui.pairing

import android.util.Log
import android.view.WindowManager
import androidx.activity.compose.LocalActivity
import androidx.activity.compose.rememberLauncherForActivityResult
import androidx.compose.foundation.Image
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.aspectRatio
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.CircularProgressIndicator
import androidx.compose.material3.ExperimentalMaterial3Api
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.ModalBottomSheet
import androidx.compose.material3.ModalBottomSheetProperties
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Text
import androidx.compose.material3.TextButton
import androidx.compose.material3.rememberModalBottomSheetState
import androidx.compose.runtime.Composable
import androidx.compose.runtime.DisposableEffect
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.rememberCoroutineScope
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.graphics.FilterQuality
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.unit.dp
import com.example.messenger.BuildConfig
import com.example.messenger.R
import com.example.messenger.ui.AppModel
import com.example.messenger.ui.PairMode
import com.example.messenger.ui.Pairing
import com.google.zxing.BarcodeFormat
import com.journeyapps.barcodescanner.BarcodeEncoder
import com.journeyapps.barcodescanner.ScanContract
import com.journeyapps.barcodescanner.ScanOptions
import kotlinx.coroutines.launch

/**
 * Pairing in person, in a sheet over the chats. SHOW: show my code, then scan theirs. SCAN: scan theirs,
 * then show mine. Like the iOS sheet, it can't be dragged or tapped away: only its buttons and back close it.
 */
@OptIn(ExperimentalMaterial3Api::class)
@Composable
fun PairSheet(model: AppModel, pairing: Pairing) {
    val camera = rememberLauncherForActivityResult(ScanContract()) { result -> result.contents?.let { model.scan(it) } }
    val prompt = stringResource(R.string.scan_their_code)
    val scan = {
        camera.launch(
            ScanOptions().setDesiredBarcodeFormats(ScanOptions.QR_CODE).setPrompt(prompt)
                .setBeepEnabled(false).setOrientationLocked(false),
        )
    }
    val sheet = rememberModalBottomSheetState(skipPartiallyExpanded = true)
    val scope = rememberCoroutineScope()
    // Slides the sheet down, then ends pairing; [then] runs after that.
    fun close(then: () -> Unit = {}) {
        scope.launch { sheet.hide() }.invokeOnCompletion {
            model.closePairing()
            then()
        }
    }
    ModalBottomSheet(
        onDismissRequest = { model.closePairing() }, // back: the sheet has already slid down
        sheetState = sheet,
        sheetGesturesEnabled = false,
        dragHandle = null,
        properties = ModalBottomSheetProperties(shouldDismissOnClickOutside = false),
    ) {
        val scanned = pairing.scanned
        Box(Modifier.fillMaxWidth().padding(horizontal = 8.dp)) {
            TextButton(onClick = { close() }, Modifier.align(Alignment.CenterStart)) {
                Text(stringResource(if (scanned == null) R.string.cancel else R.string.done))
            }
            Text(
                stringResource(if (pairing.mode == PairMode.SHOW) R.string.new_chat else R.string.scan_a_code),
                Modifier.align(Alignment.Center),
                style = MaterialTheme.typography.titleMedium,
            )
        }
        Column(
            Modifier.fillMaxSize().verticalScroll(rememberScrollState()).padding(24.dp),
            horizontalAlignment = Alignment.CenterHorizontally,
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            if (scanned == null) pairing.failure?.let { Text(it, color = MaterialTheme.colorScheme.error) }
            when {
                scanned != null -> {
                    scanned.reply?.let {
                        Qr(it)
                        Text(stringResource(R.string.let_them_scan_this))
                    }
                    Text(scanned.emoji, style = MaterialTheme.typography.displaySmall)
                    Text(stringResource(R.string.emoji_must_match), style = MaterialTheme.typography.titleMedium)
                    if (scanned.chat in model.paired) {
                        Text(stringResource(R.string.paired), color = MaterialTheme.colorScheme.primary, style = MaterialTheme.typography.titleMedium)
                        Button(onClick = { close { model.show(scanned.chat) } }) { Text(stringResource(R.string.open_chat)) }
                    } else {
                        Row(verticalAlignment = Alignment.CenterVertically, horizontalArrangement = Arrangement.spacedBy(8.dp)) {
                            CircularProgressIndicator(Modifier.size(20.dp))
                            Text(stringResource(R.string.waiting_for_other_phone_progress))
                        }
                    }
                }
                pairing.mode == PairMode.SHOW -> {
                    val offer = pairing.offer
                    if (offer == null) {
                        CircularProgressIndicator()
                    } else {
                        Qr(offer.code)
                        Text(stringResource(R.string.let_them_scan_then_scan_theirs))
                        Button(onClick = scan) { Text(prompt) }
                    }
                }
                else -> Button(onClick = scan) { Text(prompt) }
            }
            if (BuildConfig.DEBUG && scanned == null) DebugCode(model)
        }
    }
}

/** Debug builds: type or paste a code, since the emulator's camera can't see another screen. */
@Composable
private fun DebugCode(model: AppModel) {
    var code by remember { mutableStateOf("") }
    OutlinedTextField(code, { code = it }, Modifier.fillMaxWidth(), label = { Text(stringResource(R.string.debug_code_label)) }, singleLine = true)
    Button(onClick = { model.scan(code) }, enabled = code.isNotBlank()) { Text(stringResource(R.string.debug_use_code)) }
}

@Composable
private fun Qr(code: String) {
    if (BuildConfig.DEBUG) LaunchedEffect(code) { Log.i("Messenger", "pairing code: $code") } // for adb logcat
    // Full brightness and no screen timeout while a code is up: the other phone must read it, often in dim light.
    val window = LocalActivity.current?.window
    if (window != null) DisposableEffect(window) {
        val before = window.attributes.screenBrightness
        window.attributes = window.attributes.apply { screenBrightness = WindowManager.LayoutParams.BRIGHTNESS_OVERRIDE_FULL }
        window.addFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        onDispose {
            window.attributes = window.attributes.apply { screenBrightness = before }
            window.clearFlags(WindowManager.LayoutParams.FLAG_KEEP_SCREEN_ON)
        }
    }
    val bitmap = remember(code) { BarcodeEncoder().encodeBitmap(code, BarcodeFormat.QR_CODE, 720, 720).asImageBitmap() }
    Image(bitmap, stringResource(R.string.pairing_code), Modifier.fillMaxWidth().aspectRatio(1f), filterQuality = FilterQuality.None)
}
