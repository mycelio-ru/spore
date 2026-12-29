use anyhow::Result;
use server::{Builder, config::ConfigFile};
use tokio::sync::watch;

const PROJECT: &str = r#"
[[http-client]]
id = "client"
[[http-client]]
id = "private"
base_url = "https://example.invalid/"
[[volume]]
id = "input"
path = "input"
read_only = true
[[volume]]
id = "output"
path = "output"
[[volume]]
id = "hidden"
path = "hidden"
[[role]]
id = "reader"
[[role.http-client]]
id = "client"
actions = ["request"]
[[role.volume]]
id = "input"
actions = ["read", "list"]
[[principal]]
id = "ivan"
attributes = {kind = "user"}
roles = ["reader"]
[[module]]
name = "worker"
entrypoint = "worker.js"
[[instance]]
id = "processor"
module = "worker"
roles = ["reader"]
[[instance.access.volume]]
id = "output"
actions = ["write"]
"#;

async fn run(settings: &str, script: &str) -> Result<tempfile::TempDir> {
    let dir = tempfile::tempdir()?;
    std::fs::create_dir(dir.path().join("input"))?;
    std::fs::write(dir.path().join("input/a"), "ok")?;
    std::fs::write(dir.path().join("worker.js"), script)?;
    std::fs::write(
        dir.path().join("other.js"),
        "export const read = file => file.readText();",
    )?;
    let config =
        toml::from_str::<ConfigFile>(&format!("{settings}\n{PROJECT}"))?.resolve(dir.path())?;
    let (_stop, rx) = watch::channel(false);
    Builder::new(config).run(rx).await?;
    Ok(dir)
}

#[tokio::test]
async fn role_and_direct_grants_apply_after_await_and_inside_imports() -> Result<()> {
    let dir = run("[access]\nmode='strict'", r#"
        import {read} from "./other.js";
        const access = Access.current();
        if (!access.executor.id.startsWith("instance:")) throw Error("missing subject");
        if (!access.can("volume:input", "read") || access.can("volume:input", "write")) throw Error("role");
        access.require("volume:output", "write");
        const [file] = Volume.get("input").find();
        if (await read(file) !== "ok") throw Error("read");
        const output = Volume.get("output");
        const target = output.get("result");
        await target.write(new Uint8Array([42]));
        for (const fn of [
            () => read(target),
            () => HttpClient.get("client").request("http://127.0.0.1:1/", {body: target}),
            () => output.find({filter: () => { throw Error("leak"); }}),
            () => access.require("volume:output", "read")
        ]) {
            try { await fn(); throw Error("expected denial"); }
            catch (e) {
                if (!(e instanceof AccessDeniedError && e instanceof SporeError && e instanceof Error)
                    || e.code !== "ACCESS_DENIED" || e.source !== "access" || e.retryable !== false
                    || Object.keys(e.details).length || e.cause !== undefined) throw e;
            }
        }
        try { Volume.get("hidden"); throw Error("visible"); }
        catch (e) { if (!(e instanceof ReferenceError)) throw e; }
    "#).await?;
    assert_eq!(std::fs::read(dir.path().join("output/result"))?, [42]);
    Ok(())
}

#[tokio::test]
async fn permissive_allows_operations_but_explicit_checks_report_denial() -> Result<()> {
    run(
        "[access]\nmode='permissive'",
        r#"
        const access = Access.current();
        if (access.can("volume:output", "read")) throw Error("incorrect grant");
        try { access.require("volume:output", "read"); throw Error("not checked"); }
        catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
        const file = Volume.get("output").get("a");
        await file.write(new Uint8Array([65]));
        if (await file.readText() !== "A") throw Error("permissive");
    "#,
    )
    .await?;
    Ok(())
}

#[tokio::test]
async fn ordinary_projects_keep_access_and_read_only_still_applies() -> Result<()> {
    for settings in [
        "",
        "[access]\nmode='disabled'",
        "[access]\nmode='permissive'",
    ] {
        let dir = run(
            settings,
            r#"
            Volume.get("hidden").find();
            let denied = false;
            try { await Volume.get("input").get("a").write(new Uint8Array([42])); }
            catch { denied = true; }
            if (!denied) throw Error("read-only bypass");
        "#,
        )
        .await?;
        assert_eq!(std::fs::read_to_string(dir.path().join("input/a"))?, "ok");
    }
    Ok(())
}

#[test]
fn rejects_invalid_policies_at_load_time() {
    for project in [
        PROJECT.replace("reader", "*"),
        PROJECT.replace("roles = [\"reader\"]", "roles = [\"missing\"]"),
        PROJECT.replace("actions = [\"write\"]", "actions = []"),
        PROJECT.replace("\"write\"", "\"run\""),
        PROJECT.replace("id = \"client\"\nactions", "id = \"typo\"\nactions"),
        PROJECT.replace("\"request\"", "\"send\""),
        PROJECT.replace("role.volume", "role.volumes"),
        format!("{PROJECT}\n[[instance.access.database]]\nid='missing'\nactions=['read']"),
        format!("{PROJECT}\n[[instance.access.metric]]\nid='missing'\nactions=['write']"),
        format!("{PROJECT}\n[[instance.access.metric]]\nid='system'\nactions=['manage']"),
        PROJECT.replace("actions =", "deny = true\nactions ="),
        PROJECT.replace("id = \"input\"\nactions", "id = \"missing\"\nactions"),
        format!("{PROJECT}\n[[role]]\nid='reader'"),
        format!("{PROJECT}\n[[principal]]\nid='ivan'"),
        format!("{PROJECT}\n[access]\nmode='strcit'"),
    ] {
        let result = toml::from_str::<ConfigFile>(&project)
            .map_err(anyhow::Error::from)
            .and_then(|cfg| cfg.resolve(".".as_ref()).map_err(Into::into));
        assert!(result.is_err(), "accepted invalid policy: {project}");
    }
}

#[tokio::test]
async fn groups_sharing_one_module_do_not_share_grants() -> Result<()> {
    run(r#"
        [access]
        mode = "strict"
        [[instance]]
        id = "unprivileged"
        module = "worker"
        [[instance.vars]]
        restricted = true
    "#, r#"
        await Promise.resolve();
        const restricted = Instance.getVar("restricted") === true;
        if (Access.current().can("volume:input","read") === restricted) throw Error("wrong principal");
        if (restricted) {
            try { Volume.get("input"); throw Error("visible"); }
            catch (e) { if (!(e instanceof ReferenceError)) throw e; }
        } else {
            if (await Volume.get("input").get("a").readText() !== "ok") throw Error("wrong data");
        }
    "#).await?;
    Ok(())
}

#[tokio::test]
async fn model_view_does_not_authorize_inference() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let model = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples/project/inference/model/dynamic.onnx");
    std::fs::copy(model, dir.path().join("model.onnx"))?;
    std::fs::write(
        dir.path().join("worker.js"),
        r#"
        const model = Model.get("visible");
        try { await model.run(); throw Error("run permitted"); }
        catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
        try { Model.get("hidden"); throw Error("model visible"); }
        catch(e) { if (!(e instanceof ReferenceError)) throw e; }
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(
        r#"
        [access]
        mode = "strict"
        [[model]]
        id = "visible"
        path = "model.onnx"
        engine = "onnxruntime"
        [[model]]
        id = "hidden"
        path = "model.onnx"
        engine = "onnxruntime"
        [[module]]
        name = "worker"
        entrypoint = "worker.js"
        [[instance]]
        id = "worker"
        module = "worker"
        [[instance.access.model]]
        id = "visible"
        actions = ["view"]
    "#,
    )?
    .resolve(dir.path())?;
    let (_stop, rx) = watch::channel(false);
    Builder::new(config).run(rx).await.map_err(Into::into)
}

#[tokio::test]
async fn channel_rights_do_not_publish_or_transfer_with_messages() -> Result<()> {
    let dir = tempfile::tempdir()?;
    std::fs::write(
        dir.path().join("worker.js"),
        r#"
        const channel = Channel.get("bus");
        const sender = Instance.getVar("sender");
        const value = Message.builder().build();
        async function denied(promise) {
            if (!(promise instanceof Promise)) throw Error("expected promise");
            try { await promise; throw Error("allowed"); }
            catch (e) { if (!(e instanceof AccessDeniedError)) throw e; }
        }
        for (const id of ["private", "unassigned"]) {
            try { Channel.get(id); throw Error("visible"); }
            catch (e) { if (!(e instanceof ReferenceError)) throw e; }
        }
        if (sender) {
            if (channel.canClose) throw Error("manage");
            try { channel.close(); throw Error("closed"); }
            catch (e) { if (!(e instanceof AccessDeniedError)) throw e; }
            await channel.send(value);
            try { channel.tryRecv(); throw Error("consumed"); }
            catch (e) { if (!(e instanceof AccessDeniedError)) throw e; }
            await denied(channel.recv());
        } else {
            if (!channel.canClose) throw Error("no manage");
            await channel.recv();
            if (Access.current().can("channel:bus", "send")) throw Error("inherited rights");
            await denied(channel.send(value));
            if (channel.tryRecv() !== undefined) throw Error("queued");
            channel.close();
        }
    "#,
    )?;
    let config = toml::from_str::<ConfigFile>(
        r#"
        [access]
        mode = "strict"
        [[channel]]
        id = "bus"
        capacity = 1
        publish = true
        [[channel]]
        id = "private"
        capacity = 1
        [[channel]]
        id = "unassigned"
        capacity = 1
        publish = true
        [[module]]
        name = "worker"
        entrypoint = "worker.js"
        [[role]]
        id = "common"
        [[role.channel]]
        id = "private"
        actions = ["recv"]
        [[instance]]
        id = "writer"
        module = "worker"
        roles = ["common"]
        [[instance.vars]]
        sender = true
        [[instance.access.channel]]
        id = "bus"
        actions = ["send"]
        [[instance]]
        id = "reader"
        module = "worker"
        roles = ["common"]
        [[instance.access.channel]]
        id = "bus"
        actions = ["recv", "manage"]
    "#,
    )?
    .resolve(dir.path())?;
    let (_stop, rx) = watch::channel(false);
    tokio::time::timeout(
        std::time::Duration::from_secs(5),
        Builder::new(config).run(rx),
    )
    .await??;
    Ok(())
}

#[tokio::test]
async fn named_clients_check_grants_before_http_and_websocket_requests() -> Result<()> {
    for mode in ["strict", "permissive"] {
        let script = r#"
            const access = Access.current();
            access.require("http-client:client", "request");
            if (access.can("http-client:private", "request")) throw Error("wrong grant");
            let client;
            try { client = HttpClient.get("private"); }
            catch (e) { if (!(e instanceof ReferenceError)) throw e; }
            if (Boolean(client) !== PERMISSIVE) throw Error("wrong visibility");
            const allowed = HttpClient.get("client");
            for (const method of ["request", "connectWebSocket"]) {
                try { await allowed[method]("relative"); throw Error("missing URL check"); }
                catch (e) { if (!e.message.includes("expected absolute HTTP(S) URL")) throw e; }
                if (client) {
                    try { await client[method]("https://elsewhere.invalid/"); throw Error("origin bypass"); }
                    catch (e) { if (!e.message.includes("outside the configured origin")) throw e; }
                }
            }
        "#;
        run(
            &format!("[access]\nmode='{mode}'"),
            &format!("const PERMISSIVE = {};\n{script}", mode == "permissive"),
        )
        .await?;
    }
    Ok(())
}

#[tokio::test]
async fn separate_registry_read_and_write_including_vector_children() -> Result<()> {
    run(
        r#"
        [access]
        mode = "strict"
        [[metrics]]
        id = "app"
        [[instance]]
        id = "observer"
        module = "worker"
        [[instance.vars]]
        observer = true
        [[instance.access.metric]]
        id = "system"
        actions = ["read"]
        [[instance.access.metric]]
        id = "app"
        actions = ["write"]
    "#,
        r#"
        if (!Instance.getVar("observer")) {
            try { Metric.get("system"); throw Error("visible"); }
            catch(e) { if (!(e instanceof ReferenceError)) throw e; }
        } else {
            const system = Metric.get("system");
            await system.gather();
            const app = Metric.get("app");
            const scalar = app.counter("hits", {help:"count"});
            const vector = app.counter("ops", {help:"ops",labelNames:["kind"]});
            const child = vector.labels(["one"]);
            scalar.inc();
            child.inc();
            const local = Metric.createRegistry();
            for (const fn of [
                () => system.gauge("bad",{help:"bad"}),
                () => system.register(scalar),
                () => app.gather(),
                () => scalar.get(),
                () => scalar.snapshot(),
                () => scalar.collect(),
                () => child.get(),
                () => vector.collect(),
                () => local.register(scalar)
            ]) {
                try { await fn(); throw Error("expected denial: " + fn); }
                catch(e) { if (!(e instanceof AccessDeniedError)) throw e; }
            }
            if ((await local.gather()).some(f => f.name === "hits")) throw Error("registration leaked");
        }
    "#,
    )
    .await?;
    Ok(())
}
