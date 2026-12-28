const frontend = HttpClient.get("phonemes");
const tts = Model.get("tts");

export async function synthesize(text, peakLevel) {
    if (!text || text.length > 200) return null;
    const response = await frontend.request("phrase", {method: "POST", body: text});
    if (response.status === 422) return null;
    if (!response.ok) throw Error("Phonemizer unavailable");
    const {spoken, voice, input} = response.json();
    if (!Array.isArray(input) || input.length < 3 || input.length > 1001 ||
        input.length % 2 !== 1 || input.some((n, i) =>
            !Number.isInteger(n) || n < 0 || n > (i % 2 ? 60 : 1))) {
        throw Error("Invalid phoneme sequence");
    }
    const {audio} = await tts.run(Tensor.fromTypedArray(new Uint8Array(input), [1, input.length]));
    const samples = audio.toTypedArray();
    if (!samples.length || samples.length > 15 * 24000) return null;
    let peak = 0;
    for (let i = 0; i < samples.length; ++i) peak = Math.max(peak, Math.abs(samples[i]));
    if (!Number.isFinite(peak) || peak < 0.001) return null;

    // 24 kHz to the 48 kHz mono stream used by the NFM transmitter.
    const gain = peakLevel / peak;
    const pcm = new Float32Array(samples.length * 2);
    let next = 0;
    for (let i = samples.length - 1; i >= 0; --i) {
        const value = samples[i] * gain;
        pcm[2 * i] = value;
        pcm[2 * i + 1] = (value + next) / 2;
        next = value;
    }
    return {pcm, spoken, voice};
}
