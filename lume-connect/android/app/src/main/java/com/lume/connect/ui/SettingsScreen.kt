package com.lume.connect.ui

import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardActions
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.text.selection.SelectionContainer
import androidx.compose.material.icons.Icons
import androidx.compose.material.icons.outlined.Visibility
import androidx.compose.material.icons.outlined.VisibilityOff
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.OutlinedTextFieldDefaults
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.input.KeyboardCapitalization
import androidx.compose.ui.text.input.KeyboardType
import androidx.compose.ui.text.input.PasswordVisualTransformation
import androidx.compose.ui.text.input.VisualTransformation
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.brand.Chevron
import com.lume.brand.Lume
import com.lume.brand.LumeButton
import com.lume.brand.LumeCard
import com.lume.brand.LumeColumns
import com.lume.brand.LumeDivider
import com.lume.brand.LumeRow
import com.lume.brand.LumeScreen
import com.lume.brand.LumeSection

@Composable
internal fun SettingsScreen(ui: LumeUi, act: LumeActions, wide: Boolean) {
    val go = @Composable { Chevron(Lume.colors.sub) }
    LumeScreen("Ajustes", wide) {
        Column(verticalArrangement = Arrangement.spacedBy(12.dp)) {
            LumeCard(onClick = { act.open(Page.CONNECTION) }) {
                LumeRow("Conexão e identidade", if (ui.form.token.isBlank()) "Falta parear com o computador" else ui.form.deviceName, LumeSection.SIDECAR, trailing = go)
            }
            LumeCard(onClick = { act.open(Page.HEALTH) }) {
                LumeRow("Saúde do sistema", ui.health.say(), LumeSection.HEALTH, trailing = go)
            }
            LumeCard(onClick = { act.open(Page.CLIPBOARD) }) {
                LumeRow("Área de transferência", if (ui.clipSync) "Ligada" else "Desligada", LumeSection.CLIPBOARD, trailing = go)
            }
            LumeCard(onClick = { act.open(Page.CONSOLE) }) {
                LumeRow("Console", "Comandos pelo Shizuku", LumeSection.ADB, trailing = go)
            }
        }
    }
}

@Composable
internal fun ConnectionPage(ui: LumeUi, act: LumeActions, wide: Boolean) {
    val f = ui.form
    var showToken by remember { mutableStateOf(false) }
    LumeScreen("Conexão e identidade", wide, act::back) {
        LumeColumns(
            wide,
            first = {
                LumeCard {
                    Column(verticalArrangement = Arrangement.spacedBy(10.dp)) {
                        Field("Nome do aparelho", f.deviceName) { act.form(f.copy(deviceName = it)) }
                        Field("Identificador", f.deviceId, code = true) { act.form(f.copy(deviceId = it)) }
                        Field("Token do pareamento", f.token, code = true, hidden = !showToken, trailing = {
                            IconButton({ showToken = !showToken }) {
                                Icon(
                                    if (showToken) Icons.Outlined.VisibilityOff else Icons.Outlined.Visibility,
                                    if (showToken) "Ocultar token" else "Mostrar token", tint = Lume.colors.sub,
                                )
                            }
                        }) { act.form(f.copy(token = it)) }
                        Field("Endereço pela internet (WSS)", f.relayWssUrl, uri = true) { act.form(f.copy(relayWssUrl = it)) }
                        Field("Endereço no Tailscale", f.tailscaleWsUrl, uri = true) { act.form(f.copy(tailscaleWsUrl = it)) }
                        Field("Bluetooth do computador", f.hubBtMac, code = true) { act.form(f.copy(hubBtMac = it)) }
                        Field("Bluetooth do fone", f.headsetMac, code = true, last = true) { act.form(f.copy(headsetMac = it)) }
                    }
                    Spacer(Modifier.height(14.dp))
                    LumeButton(if (ui.formSaved) "Salvo, reconectando" else "Salvar e reconectar", act::saveForm)
                }
            },
            second = {
                LumeCard {
                    val c = Lume.colors
                    Text("Na rede agora", fontSize = 15.5.sp, lineHeight = 21.sp, fontWeight = FontWeight.SemiBold, color = c.fg)
                    if (ui.conn.onlineDevices.isEmpty()) {
                        Text(
                            if (ui.conn.connected) "Nenhum outro aparelho" else ui.conn.statusLabel,
                            Modifier.padding(top = 4.dp), fontSize = 13.sp, lineHeight = 18.sp, color = c.sub,
                        )
                    }
                    ui.conn.onlineDevices.forEach { peer ->
                        LumeDivider()
                        LumeRow(
                            peer.name.ifBlank { peer.deviceId },
                            (if (peer.role == "desktop") "Computador" else "Aparelho") + " · " + peer.deviceId,
                        )
                    }
                }
            },
        )
    }
}

@Composable
internal fun ConsolePage(ui: LumeUi, act: LumeActions, wide: Boolean) {
    val c = Lume.colors
    val con = ui.console
    LumeScreen("Console", wide, act::back) {
        LumeCard {
            Field("Comando", con.command, code = true, last = true, onDone = act::runConsole, onChange = act::console)
            Spacer(Modifier.height(12.dp))
            LumeButton(if (con.running) "Executando…" else "Executar", act::runConsole, enabled = !con.running && con.command.isNotBlank())
        }
        con.output?.let { out ->
            Spacer(Modifier.height(12.dp))
            LumeCard {
                SelectionContainer {
                    Text(
                        out.ifBlank { "Sem saída" }, fontFamily = FontFamily.Monospace,
                        fontSize = 12.5.sp, lineHeight = 18.sp, color = if (out.isBlank()) c.sub else c.fg,
                    )
                }
            }
        }
    }
}

@Composable
private fun Field(
    label: String,
    value: String,
    code: Boolean = false,
    uri: Boolean = false,
    hidden: Boolean = false,
    last: Boolean = false,
    trailing: @Composable (() -> Unit)? = null,
    onDone: (() -> Unit)? = null,
    onChange: (String) -> Unit,
) {
    val c = Lume.colors
    OutlinedTextField(
        value = value,
        onValueChange = onChange,
        label = { Text(label) },
        singleLine = true,
        trailingIcon = trailing,
        visualTransformation = if (hidden) PasswordVisualTransformation() else VisualTransformation.None,
        keyboardOptions = KeyboardOptions(
            capitalization = if (code || uri) KeyboardCapitalization.None else KeyboardCapitalization.Words,
            autoCorrectEnabled = false,
            keyboardType = when {
                hidden -> KeyboardType.Password
                uri -> KeyboardType.Uri
                code -> KeyboardType.Ascii
                else -> KeyboardType.Text
            },
            imeAction = if (last) ImeAction.Done else ImeAction.Next,
        ),
        keyboardActions = if (onDone != null) KeyboardActions(onDone = { onDone() }) else KeyboardActions.Default,
        shape = RoundedCornerShape(16.dp),
        colors = OutlinedTextFieldDefaults.colors(
            focusedBorderColor = c.accent, unfocusedBorderColor = c.fg.copy(alpha = 0.18f),
            focusedLabelColor = c.accent, unfocusedLabelColor = c.sub,
            focusedTextColor = c.fg, unfocusedTextColor = c.fg, cursorColor = c.accent,
        ),
        modifier = Modifier.fillMaxWidth(),
    )
}
