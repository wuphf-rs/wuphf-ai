fn main() -> Result<(), Box<dyn std::error::Error>> {
    tonic_build::configure()
        .build_server(true)
        .build_client(true)
        .boxed(".wuphf.connector.v1.ServerFrame.body.message_create")
        // The largest client frame by far once it carries the chat's name as
        // parts (plan 099): boxed like its server counterpart.
        .boxed(".wuphf.connector.v1.ClientFrame.body.message_create")
        // Rare and large: kept off the frame enums (plan 090).
        .boxed(".wuphf.connector.v1.MessageCreateEvent.sticker_pack")
        .boxed(".wuphf.connector.v1.MessageCreateDispatch.sticker_pack")
        .compile_protos(
            &[
                "common.proto",
                "media.proto",
                "client.proto",
                "server.proto",
                "connector.proto",
                "observer.proto",
                "functions.proto",
                "plugin.proto",
                "health.proto",
                "lifecycle.proto",
            ],
            &["."],
        )?;
    Ok(())
}
