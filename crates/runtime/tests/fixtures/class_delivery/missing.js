const channel = Channel.get("classes");
for (const confidence of [0.25, 0.75]) {
    const metadata = Codec.unmarshal((await channel.recv()).getField("metadata"));
    if (metadata.nodes[0].confidence !== confidence) throw Error("missing metadata");
}
