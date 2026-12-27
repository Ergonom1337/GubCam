package com.gubcam.app.ui.m3e

import android.graphics.Matrix
import android.graphics.Path as AndroidPath
import androidx.compose.ui.geometry.Size
import androidx.compose.ui.graphics.Outline
import androidx.compose.ui.graphics.Shape
import androidx.compose.ui.graphics.asComposePath
import androidx.compose.ui.unit.Density
import androidx.compose.ui.unit.LayoutDirection
import androidx.graphics.shapes.CornerRounding
import androidx.graphics.shapes.Morph
import androidx.graphics.shapes.RoundedPolygon
import androidx.graphics.shapes.circle
import androidx.graphics.shapes.rectangle
import androidx.graphics.shapes.star
import androidx.graphics.shapes.toPath
import kotlin.math.min

/**
 * Normalized Material 3 Expressive polygon library built on `androidx.graphics:graphics-shapes:1.0.1`
 * (since `MaterialShapes` is not public in `material3:1.4.0`).
 * All polygons are normalized to the `[0, 1] x [0, 1]` bounding box for clean morphing.
 */
object GubCamMaterialShapes {
    val Circle: RoundedPolygon by lazy {
        RoundedPolygon.circle(numVertices = 12).normalized()
    }

    val Squircle: RoundedPolygon by lazy {
        RoundedPolygon.rectangle(
            width = 1f,
            height = 1f,
            rounding = CornerRounding(radius = 0.28f, smoothing = 0.65f),
        ).normalized()
    }

    val Cookie8: RoundedPolygon by lazy {
        RoundedPolygon.star(
            numVerticesPerRadius = 8,
            radius = 1f,
            innerRadius = 0.80f,
            rounding = CornerRounding(radius = 0.26f, smoothing = 0.4f),
        ).normalized()
    }

    val SoftBurst: RoundedPolygon by lazy {
        RoundedPolygon.star(
            numVerticesPerRadius = 10,
            radius = 1f,
            innerRadius = 0.72f,
            rounding = CornerRounding(radius = 0.16f, smoothing = 0.35f),
        ).normalized()
    }

    val Clover4: RoundedPolygon by lazy {
        RoundedPolygon.star(
            numVerticesPerRadius = 4,
            radius = 1f,
            innerRadius = 0.56f,
            rounding = CornerRounding(radius = 0.40f, smoothing = 0.25f),
        ).normalized()
    }
}

/**
 * Compose [Shape] wrapping an `androidx.graphics.shapes.Morph` at a given [percentage] (`0f..1f`).
 */
class MorphPolygonShape(
    private val morph: Morph,
    private val percentage: Float,
    private val rotationDegrees: Float = 0f,
    private val preserveAspect: Boolean = true,
) : Shape {
    private val matrix = Matrix()
    private val androidPath = AndroidPath()

    override fun createOutline(
        size: Size,
        layoutDirection: LayoutDirection,
        density: Density,
    ): Outline {
        androidPath.rewind()
        morph.toPath(progress = percentage.coerceIn(0f, 1f), path = androidPath)
        matrix.reset()
        if (rotationDegrees != 0f) {
            matrix.postRotate(rotationDegrees, 0.5f, 0.5f)
        }
        if (preserveAspect) {
            val scale = min(size.width, size.height)
            val dx = (size.width - scale) / 2f
            val dy = (size.height - scale) / 2f
            matrix.postScale(scale, scale)
            matrix.postTranslate(dx, dy)
        } else {
            matrix.postScale(size.width, size.height)
        }
        androidPath.transform(matrix)
        return Outline.Generic(androidPath.asComposePath())
    }
}

/**
 * Compose [Shape] wrapping a normalized [RoundedPolygon].
 */
class RoundedPolygonShape(
    private val polygon: RoundedPolygon,
    private val rotationDegrees: Float = 0f,
    private val preserveAspect: Boolean = true,
) : Shape {
    private val matrix = Matrix()
    private val androidPath = AndroidPath()

    override fun createOutline(
        size: Size,
        layoutDirection: LayoutDirection,
        density: Density,
    ): Outline {
        androidPath.rewind()
        polygon.toPath(path = androidPath)
        matrix.reset()
        if (rotationDegrees != 0f) {
            matrix.postRotate(rotationDegrees, 0.5f, 0.5f)
        }
        if (preserveAspect) {
            val scale = min(size.width, size.height)
            val dx = (size.width - scale) / 2f
            val dy = (size.height - scale) / 2f
            matrix.postScale(scale, scale)
            matrix.postTranslate(dx, dy)
        } else {
            matrix.postScale(size.width, size.height)
        }
        androidPath.transform(matrix)
        return Outline.Generic(androidPath.asComposePath())
    }
}
