package com.lume.connect.ui

import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.height
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextOverflow
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import com.lume.brand.Lume
import com.lume.brand.LumeCard
import com.lume.brand.LumeDivider
import com.lume.brand.LumeScreen
import com.lume.brand.LumeSection
import com.lume.brand.LumeSwitchRow

@Composable
internal fun ClipboardPage(ui: LumeUi, act: LumeActions, wide: Boolean) {
    val c = Lume.colors
    LumeScreen("Área de transferência", wide, act::back) {
        LumeCard {
            LumeSwitchRow("Sincronizar", ui.clipSync, act::clipSync, "O que você copia aparece nos dois lados", LumeSection.CLIPBOARD)
        }
        Spacer(Modifier.height(12.dp))
        LumeCard {
            val clips = ui.clips.take(12)
            if (clips.isEmpty()) {
                Text("Nada copiado ainda", fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.SemiBold, color = c.fg)
                Text(
                    if (ui.clipSync) "Copie um texto ou uma imagem aqui ou no computador." else "Ligue a sincronização para começar.",
                    fontSize = 13.sp, lineHeight = 18.sp, color = c.sub,
                )
            }
            clips.forEachIndexed { i, clip ->
                if (i > 0) LumeDivider()
                Text(
                    clip.preview, fontSize = 15.sp, lineHeight = 20.sp, fontWeight = FontWeight.Medium, color = c.fg,
                    maxLines = 2, overflow = TextOverflow.Ellipsis,
                )
                Text(
                    if (clip.direction == "kept") "Por segurança, fica só neste aparelho"
                    else (if (clip.direction == "in") "De " else "Para ") + clip.peer + if (clip.secret) " · senha" else "",
                    fontSize = 13.sp, lineHeight = 18.sp, color = c.sub,
                )
            }
        }
    }
}
