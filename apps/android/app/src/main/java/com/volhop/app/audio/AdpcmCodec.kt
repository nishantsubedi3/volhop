package com.volhop.app.audio

/**
 * Bit-identical Kotlin port of Rust `crates/dsp/src/adpcm.rs`.
 * Self-contained stereo IMA-ADPCM (~386 kbps @ 48 kHz stereo, 0 ms lookahead).
 */
object AdpcmCodec {
    const val HEADER_LEN: Int = 6

    private val INDEX_TABLE = intArrayOf(
        -1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8,
    )

    private val STEP_TABLE = intArrayOf(
        7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60,
        66, 73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371,
        408, 449, 494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878,
        2066, 2272, 2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845,
        8630, 9493, 10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086,
        29794, 32767,
    )

    fun encodeStereo(pcmS16Le: ByteArray, length: Int = pcmS16Le.size): ByteArray {
        val nFrames = length / 4
        if (nFrames <= 0) return ByteArray(0)

        var predL = readLeShort(pcmS16Le, 0)
        var predR = readLeShort(pcmS16Le, 2)
        var idxL = 0
        var idxR = 0

        val out = ByteArray(HEADER_LEN + (nFrames - 1))
        writeLeShort(out, 0, predL)
        out[2] = 0
        writeLeShort(out, 3, predR)
        out[5] = 0

        for (i in 1 until nFrames) {
            val base = i * 4
            val sl = readLeShort(pcmS16Le, base)
            val sr = readLeShort(pcmS16Le, base + 2)

            val stepL = STEP_TABLE[idxL]
            val encL = encodeNibble(sl, predL, idxL, stepL)
            predL = encL.first
            idxL = encL.second
            val nl = encL.third

            val stepR = STEP_TABLE[idxR]
            val encR = encodeNibble(sr, predR, idxR, stepR)
            predR = encR.first
            idxR = encR.second
            val nr = encR.third

            out[HEADER_LEN + i - 1] = ((nl and 0x0F) or ((nr and 0x0F) shl 4)).toByte()
        }
        return out
    }

    fun decodeStereo(adpcm: ByteArray, offset: Int = 0, length: Int = adpcm.size - offset): ByteArray {
        if (length < HEADER_LEN) return ByteArray(0)
        var predL = readLeShort(adpcm, offset)
        var idxL = (adpcm[offset + 2].toInt() and 0xFF).coerceIn(0, 88)
        var predR = readLeShort(adpcm, offset + 3)
        var idxR = (adpcm[offset + 5].toInt() and 0xFF).coerceIn(0, 88)

        val extra = length - HEADER_LEN
        val out = ByteArray((1 + extra) * 4)
        writeLeShort(out, 0, predL)
        writeLeShort(out, 2, predR)

        for (i in 0 until extra) {
            val b = adpcm[offset + HEADER_LEN + i].toInt() and 0xFF
            val decL = decodeNibble(b and 0x0F, predL, idxL)
            predL = decL.first
            idxL = decL.second

            val decR = decodeNibble((b ushr 4) and 0x0F, predR, idxR)
            predR = decR.first
            idxR = decR.second

            val outBase = (1 + i) * 4
            writeLeShort(out, outBase, predL)
            writeLeShort(out, outBase + 2, predR)
        }
        return out
    }

    private fun encodeNibble(sample: Int, predIn: Int, idxIn: Int, step: Int): Triple<Int, Int, Int> {
        var diff = sample - predIn
        var code = 0
        if (diff < 0) {
            code = 8
            diff = -diff
        }
        var delta = step shr 3
        if (diff >= step) {
            code = code or 4
            diff -= step
            delta += step
        }
        val s2 = step shr 1
        if (diff >= s2) {
            code = code or 2
            diff -= s2
            delta += s2
        }
        val s3 = step shr 2
        if (diff >= s3) {
            code = code or 1
            delta += s3
        }
        val pred = (if ((code and 8) != 0) predIn - delta else predIn + delta).coerceIn(-32768, 32767)
        val idx = (idxIn + INDEX_TABLE[code]).coerceIn(0, 88)
        return Triple(pred, idx, code)
    }

    private fun decodeNibble(code: Int, predIn: Int, idxIn: Int): Pair<Int, Int> {
        val step = STEP_TABLE[idxIn]
        var delta = step shr 3
        if ((code and 4) != 0) delta += step
        if ((code and 2) != 0) delta += step shr 1
        if ((code and 1) != 0) delta += step shr 2
        val pred = (if ((code and 8) != 0) predIn - delta else predIn + delta).coerceIn(-32768, 32767)
        val idx = (idxIn + INDEX_TABLE[code and 0x0F]).coerceIn(0, 88)
        return pred to idx
    }

    private fun readLeShort(buf: ByteArray, offset: Int): Int {
        val lo = buf[offset].toInt() and 0xFF
        val hi = buf[offset + 1].toInt()
        return (hi shl 8) or lo
    }

    private fun writeLeShort(buf: ByteArray, offset: Int, value: Int) {
        buf[offset] = (value and 0xFF).toByte()
        buf[offset + 1] = ((value ushr 8) and 0xFF).toByte()
    }
}
