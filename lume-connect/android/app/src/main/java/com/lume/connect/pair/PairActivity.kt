package com.lume.connect.pair

import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.compose.BackHandler
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.setValue
import androidx.compose.ui.Modifier
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.style.TextAlign
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.sp
import androidx.lifecycle.compose.collectAsStateWithLifecycle
import com.lume.brand.Lume
import com.lume.brand.LumeButton
import com.lume.brand.LumeCard
import com.lume.brand.LumeScreen
import com.lume.brand.LumeTheme
import com.lume.connect.pair.PairExchange.Phase
import kotlinx.coroutines.delay

/**
 * The code to compare with the computer's, and the only place where this side says yes. The
 * computer opens it over the cable; no other app can (DUMP), nor draw over it.
 */
class PairActivity : ComponentActivity() {
    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        enableEdgeToEdge()
        window.setHideOverlayWindows(true)
        window.decorView.filterTouchesWhenObscured = true
        val x = PairProvider.of(this)
        setContent {
            val v by x.view.collectAsStateWithLifecycle()
            LaunchedEffect(v.phase) {
                // It expires by itself only when asked.
                while (v.phase.running) {
                    delay(1000)
                    x.running()
                }
            }
            LumeTheme { PairPage(v, x::confirm, { x.different() }, { x.cancel() }, x::allowReplace, ::finish) }
        }
    }
}

@Composable
internal fun PairPage(
    v: PairExchange.View, same: (String) -> Unit, different: () -> Unit, cancel: () -> Unit, replace: () -> Unit, close: () -> Unit,
) {
    val c = Lume.colors
    val leave = { if (v.phase.running) cancel(); close() }
    BackHandler(onBack = leave)
    LumeScreen("Chave do computador", wide = false, onBack = leave) {
        LumeCard {
            Text(v.title(), fontSize = 17.sp, lineHeight = 23.sp, fontWeight = FontWeight.SemiBold, color = c.fg)
            Spacer(Modifier.height(6.dp))
            Text(v.text(), fontSize = 14.sp, lineHeight = 20.sp, color = c.sub)
            if (v.phase == Phase.COMPARE || v.phase == Phase.CONFIRMED) {
                Spacer(Modifier.height(18.dp))
                Text(
                    v.code.chunked(3).joinToString(" "), Modifier.fillMaxWidth(), fontSize = 44.sp, lineHeight = 52.sp,
                    fontWeight = FontWeight.SemiBold, textAlign = TextAlign.Center, color = c.fg,
                    style = LocalTextStyle.current.copy(fontFeatureSettings = "tnum"),
                )
            }
            Spacer(Modifier.height(18.dp))
            when {
                v.phase == Phase.COMPARE -> {
                    // Neither stands out, nor takes the touch meant for what was there before.
                    var ready by remember { mutableStateOf(false) }
                    LaunchedEffect(v.code) {
                        delay(600)
                        ready = true
                    }
                    LumeButton("São iguais", { if (ready) same(v.code) }, quiet = true)
                    Spacer(Modifier.height(10.dp))
                    LumeButton("São diferentes", { if (ready) different() }, quiet = true)
                }
                v.phase.running -> LumeButton("Cancelar", leave, quiet = true)
                v.foreign -> {
                    LumeButton("Trocar a chave", replace)
                    Spacer(Modifier.height(10.dp))
                    LumeButton("Manter a chave de agora", close, quiet = true)
                }
                else -> LumeButton("Fechar", close, quiet = true)
            }
        }
    }
}

private fun PairExchange.View.title() = when {
    phase == Phase.BEGUN -> "Falando com o computador…"
    phase == Phase.COMPARE -> "Os dois códigos são iguais?"
    phase == Phase.CONFIRMED -> "Falta confirmar no computador"
    foreign -> "Este aparelho já tem uma chave"
    phase == Phase.KEPT -> "Chave guardada"
    phase == Phase.DIFFERENT -> "Códigos diferentes: nada foi aceito"
    phase == Phase.EXPIRED -> "O tempo acabou"
    phase == Phase.CANCELLED -> "Cancelado"
    phase == Phase.FAILED -> "Não deu certo"
    else -> "Comece pelo computador"
}

private fun PairExchange.View.text() = when {
    phase == Phase.BEGUN -> "Deixe o cabo ligado."
    phase == Phase.COMPARE -> "Compare com o código que está na tela do computador. Só diga que são iguais se todos os números baterem."
    phase == Phase.CONFIRMED -> "Confirme também na outra tela. Deixe o cabo ligado."
    foreign -> "O computador ligado no cabo não fez essa chave. Ela pode ser de outro computador, ou de alguém que entrou pela internet. " +
        "Só troque se você sabe por que ela está aqui. Se não sabe, troque antes o token do pareamento."
    phase == Phase.KEPT -> "Daqui em diante, este aparelho só obedece ao seu computador. Já pode tirar o cabo."
    phase == Phase.DIFFERENT -> "Alguém pode estar no meio da conexão. O aparelho não aceita mais comandos até uma chave nova pelo cabo."
    phase == Phase.EXPIRED || phase == Phase.CANCELLED || phase == Phase.FAILED -> "Nada mudou. Para tentar de novo, comece pelo computador."
    else -> "Ligue o cabo e, no computador, abra os ajustes do Lume Connect."
}
