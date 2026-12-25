package com.lume.connect.ui

import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.brand.Chevron
import com.lume.brand.Lume
import com.lume.brand.LumeButton
import com.lume.brand.LumeCard
import com.lume.brand.LumeRow
import com.lume.brand.LumeScreen
import com.lume.brand.LumeSection
import com.lume.connect.remote.Inject

/** The computer's mouse and keyboard here: what works now, and what the person may allow. */
@Composable
internal fun UniversalPage(ui: LumeUi, act: LumeActions, wide: Boolean) {
    val c = Lume.colors
    val u = ui.universal
    LumeScreen("Controle universal", wide, act::back) {
        LumeCard {
            LumeRow(
                if (u.connected && u.far) "Pelo Tailscale" else "Pelo Wi‑Fi",
                when {
                    !u.possible -> "Ainda não: por enquanto, só com o cabo"
                    u.inject == Inject.PAUSED -> "Pausado neste aparelho"
                    u.inject == Inject.NONE -> "Falta permitir"
                    u.connected -> "Pronto: empurre o ponteiro para além da borda"
                    u.wanted && u.tailscaleOff -> "O computador não está nesta rede. Fora de casa, ligue o Tailscale neste aparelho"
                    u.wanted -> "Procurando o computador"
                    else -> "Escolha a borda no computador, em Settings > Displays"
                },
                LumeSection.UNIVERSAL,
            )
            Spacer(Modifier.height(10.dp))
            Column {
                Text(
                    if (!u.possible) "Com o cabo ligado e a borda escolhida em Settings > Displays, empurre o ponteiro para além dela. Sem o cabo, só depois que o computador e este aparelho tiverem uma chave só deles."
                    else when (u.inject) {
                        Inject.HID -> "Mouse e teclado completos, pelo Shizuku."
                        Inject.TOUCH -> "Clique, arrasto, rolagem e texto. Sem botão direito e sem destaque ao passar por cima; as teclas só valem em campos de texto. Com o Shizuku ativo, mouse e teclado ficam completos."
                        Inject.PAUSED -> "O mouse do computador não entra aqui, nem pelo cabo. O lugar na borda da tela fica guardado."
                        Inject.NONE -> "Ligue o Lume na acessibilidade do Android para usar o mouse e o teclado do computador sem o cabo. O Lume não lê o que aparece na tela."
                    },
                    fontSize = 13.sp, lineHeight = 18.sp, color = c.sub,
                )
            }
            if (u.possible && u.inject == Inject.PAUSED) {
                Spacer(Modifier.height(14.dp))
                LumeButton("Religar", { act.pauseUniversal(false) })
            } else if (u.possible && u.connected && u.inject != Inject.NONE) {
                Spacer(Modifier.height(14.dp))
                LumeButton("Pausar", { act.pauseUniversal(true) })
            }
            if (u.possible && u.inject == Inject.NONE) {
                Spacer(Modifier.height(14.dp))
                LumeButton("Abrir a acessibilidade", act::allowPointer)
            }
        }
        Spacer(Modifier.height(12.dp))
        LumeCard(onClick = if (ui.dragAllowed) null else act::allowDrag) {
            LumeRow(
                "Arrastar arquivos para o computador",
                if (ui.dragAllowed) "Permitido, com o cabo" else "Falta permitir",
                LumeSection.SIDECAR,
                trailing = if (ui.dragAllowed) null else { { Chevron(c.sub) } },
            )
        }
    }
}
