fn main() {
    #[cfg(feature = "gnuradio")]
    {
        let graph = "examples/gnuradio/graph.cc";
        println!("cargo:rerun-if-changed={graph}");
        cc::Build::new()
            .cpp(true)
            .std("c++17")
            .file(graph)
            .compile("nfm_graph");
    }
}
