package com.volhop.app.ui.theme

import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.Typography
import androidx.compose.material3.darkColorScheme
import androidx.compose.runtime.Composable
import androidx.compose.ui.graphics.Color
import androidx.compose.ui.text.TextStyle
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.unit.TextUnit
import androidx.compose.ui.unit.dp
import androidx.compose.ui.unit.em
import androidx.compose.ui.unit.sp

/** Exact dark color semantics matching the Linux GTK4/Libadwaita dashboard and `docs/PLAN.md`. */
object VolhopColors {
    val Background = Color(0xFF0B0F17)
    val BackgroundAlt = Color(0xFF0E1420)
    val Surface = Color(0xFF111827)
    val SurfaceElevated = Color(0xFF182234)
    val Border = Color(0xFF25324A)
    val BorderSoft = Color(0xFF1C273B)
    val TextPrimary = Color(0xFFE6EDF7)
    val TextMuted = Color(0xFF94A3B8)

    val Wifi = Color(0xFF38BDF8)
    val Bluetooth = Color(0xFFA78BFA)
    val Healthy = Color(0xFF34D399)
    val Warn = Color(0xFFFBBF24)
    val Critical = Color(0xFFFB7185)
}

/** Shared corner radii matching the modernized dashboard geometry. */
object VolhopRadii {
    val Card = 16.dp
    val Control = 10.dp
    val Tile = 10.dp
}

/** Reusable typography helpers with tabular monospace numerals for non-jumping live metrics. */
object VolhopTextStyles {
    val SectionHeader = TextStyle(
        color = VolhopColors.TextMuted,
        fontSize = 11.sp,
        fontWeight = FontWeight.Bold,
        letterSpacing = 0.08.em,
    )

    fun tabularMono(
        fontSize: TextUnit,
        fontWeight: FontWeight = FontWeight.SemiBold,
        color: Color = VolhopColors.TextPrimary,
    ) = TextStyle(
        color = color,
        fontSize = fontSize,
        fontWeight = fontWeight,
        fontFamily = FontFamily.Monospace,
        fontFeatureSettings = "tnum",
    )
}

private val VolhopTypography = Typography(
    titleMedium = TextStyle(
        color = VolhopColors.TextPrimary,
        fontSize = 17.sp,
        fontWeight = FontWeight.Bold,
        letterSpacing = (-0.01).em,
    ),
    bodyMedium = TextStyle(
        color = VolhopColors.TextPrimary,
        fontSize = 13.sp,
        fontWeight = FontWeight.Normal,
    ),
    labelMedium = TextStyle(
        color = VolhopColors.TextMuted,
        fontSize = 11.5.sp,
        fontWeight = FontWeight.SemiBold,
    ),
)

private val VolhopDarkScheme = darkColorScheme(
    primary = VolhopColors.Wifi,
    onPrimary = VolhopColors.Background,
    secondary = VolhopColors.Bluetooth,
    onSecondary = VolhopColors.Background,
    tertiary = VolhopColors.Healthy,
    background = VolhopColors.Background,
    onBackground = VolhopColors.TextPrimary,
    surface = VolhopColors.Surface,
    onSurface = VolhopColors.TextPrimary,
    surfaceVariant = VolhopColors.SurfaceElevated,
    onSurfaceVariant = VolhopColors.TextMuted,
    error = VolhopColors.Critical,
    outline = VolhopColors.Border,
)

@Composable
fun VolhopTheme(content: @Composable () -> Unit) {
    MaterialTheme(
        colorScheme = VolhopDarkScheme,
        typography = VolhopTypography,
        content = content,
    )
}
