const radio = SignalDevice.get("hackrf");
const rx = SignalGraph.get("receiver");
const tx = SignalGraph.get("transmitter");
const rxHz = Instance.getVar("rx_hz");
const txHz = Number(Instance.getVar("tx_hz"));
if (!Number.isSafeInteger(txHz) || txHz <= 0) throw Error("Run check.py with --ptt SERIAL");

async function checkRx() {
    const block = await Channel.get("rx_iq").recv();
    if (block.centerHz !== rxHz || block.position !== 0n || block.frames === 0n) {
        throw Error("Unexpected RX frequency or first block");
    }
    return block.generation;
}

await radio.setCenterFrequency(rxHz);
await rx.start();
try {
    const before = await checkRx();
    const stopped = rx.wait();
    await radio.ptt("transmitter", txHz);
    try {
        if (await stopped !== "stopped" || await tx.wait() !== "eof") {
            throw Error("Incomplete RX/TX cycle");
        }
    } finally {
        await radio.ptt(null);
    }
    if (await checkRx() <= before) throw Error("Missing fresh RX generation");
} finally {
    await rx.stop();
}
console.log("PTT verified, RX restored at", rxHz, "Hz and stopped");
