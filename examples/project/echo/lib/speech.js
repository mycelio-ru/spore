// GigaAM v3 CTC (blank 33) and MMS ru token IDs from the pinned vocabularies.
const letters = " абвгдежзийклмнопрстуфхцчшщъыьэюя_";
const tokens = "ч дьяйсуао20ъынлжхшзc_пmюэр4щo–фqицк1еб-твгм";

function decode(logits) {
    const [batch, frames, classes] = logits.shape;
    if (batch !== 1 || classes !== letters.length) throw Error("Unexpected ASR vocabulary");
    const scores = logits.toTypedArray();
    let text = "", previous = 33;
    for (let i = 0; i < frames * classes; i += classes) {
        let best = 0;
        for (let j = 1; j < classes; ++j) {
            if (scores[i + j] > scores[i + best]) best = j;
        }
        if (!Number.isFinite(scores[i + best])) throw Error("Invalid ASR logits");
        if (best !== 33 && best !== previous) text += letters[best];
        previous = best;
    }
    return text.trim().replace(/ +/g, " ");
}

export async function transcribe(pcm) {
    // Mono NFM, 48 kHz. Average each group of three.
    const input = new Float32Array(Math.floor(pcm.length / 3));
    if (input.length < 1600) return "";
    let sum = 0, power = 0;
    for (let i = 0, j = 0; i < input.length; ++i, j += 3) {
        const x = (pcm[j] + pcm[j + 1] + pcm[j + 2]) / 3;
        input[i] = x;
        sum += x;
        power += x * x;
    }
    const mean = sum / input.length;
    const variance = power / input.length - mean * mean;
    if (!(variance > 1e-7) || !Number.isFinite(variance)) return "";
    const { log_probs } = await Model.get("asr").run(Tensor.fromTypedArray(input, [1, input.length]));
    return decode(log_probs);
}

export async function synthesize(text, peakLevel = 0.9) {
    text = text.trim();
    if (!/[а-я]/.test(text) || text.length > 200) return null;
    // MMS alternates blank (0) and character IDs, including both end blanks.
    const ids = new Uint8Array(2 * text.length + 1);
    for (let i = 0; i < text.length; ++i) {
        const id = tokens.indexOf(text[i]);
        if (id < 0) throw Error("Unsupported MMS character");
        ids[2 * i + 1] = id;
    }
    const { waveform } = await Model.get("tts").run(Tensor.fromTypedArray(ids, [1, ids.length]));
    const samples = waveform.toTypedArray();
    if (!samples.length || samples.length > 15 * 16000) return null;
    let peak = 0;
    for (let i = 0; i < samples.length; ++i) peak = Math.max(peak, Math.abs(samples[i]));
    if (!Number.isFinite(peak) || peak < 0.001) return null;

    // Linear interpolation to 48 kHz. The NFM transmitter bandlimits to 3 kHz.
    const pcm = new Float32Array(samples.length * 3);
    const gain = peakLevel / peak;
    for (let i = 0, j = 0; i < samples.length; ++i, j += 3) {
        const a = samples[i] * gain;
        const b = i + 1 < samples.length ? samples[i + 1] * gain : 0;
        pcm[j] = a;
        pcm[j + 1] = (2 * a + b) / 3;
        pcm[j + 2] = (a + 2 * b) / 3;
    }
    return pcm;
}
