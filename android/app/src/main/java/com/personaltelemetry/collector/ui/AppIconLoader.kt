package com.personaltelemetry.collector.ui

import android.content.Context
import android.graphics.Bitmap
import android.graphics.Canvas
import android.graphics.drawable.BitmapDrawable
import androidx.compose.runtime.Composable
import androidx.compose.runtime.produceState
import androidx.compose.ui.graphics.ImageBitmap
import androidx.compose.ui.graphics.asImageBitmap
import androidx.compose.ui.platform.LocalContext
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.withContext
import java.util.concurrent.ConcurrentHashMap

object AppIconCache {
    private val cache = ConcurrentHashMap<String, ImageBitmap>()

    suspend fun load(context: Context, packageName: String): ImageBitmap? {
        cache[packageName]?.let { return it }
        return withContext(Dispatchers.IO) {
            cache[packageName]?.let { return@withContext it }
            val loaded = try {
                val drawable = context.packageManager.getApplicationIcon(packageName)
                val bitmap = when (drawable) {
                    is BitmapDrawable -> scaleDown(drawable.bitmap, 96)
                    else -> {
                        val size = 96
                        Bitmap.createBitmap(size, size, Bitmap.Config.ARGB_8888).also { bmp ->
                            val canvas = Canvas(bmp)
                            drawable.setBounds(0, 0, canvas.width, canvas.height)
                            drawable.draw(canvas)
                        }
                    }
                }
                bitmap.asImageBitmap()
            } catch (_: Exception) {
                null
            }
            if (loaded != null) {
                cache[packageName] = loaded
            }
            loaded
        }
    }

    private fun scaleDown(src: Bitmap, maxSize: Int): Bitmap {
        if (src.width <= maxSize && src.height <= maxSize) return src
        val ratio = minOf(maxSize.toFloat() / src.width, maxSize.toFloat() / src.height)
        val w = (src.width * ratio).toInt().coerceAtLeast(1)
        val h = (src.height * ratio).toInt().coerceAtLeast(1)
        return Bitmap.createScaledBitmap(src, w, h, true)
    }
}

@Composable
fun rememberAppIcon(packageName: String): ImageBitmap? {
    val context = LocalContext.current
    val state = produceState<ImageBitmap?>(initialValue = null, packageName) {
        value = AppIconCache.load(context, packageName)
    }
    return state.value
}
