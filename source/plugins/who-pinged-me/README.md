# Who Pinged Me

Open **Who Pinged Me** from the `@` button under Home in Sunbird desktop. The local server occupies the workspace beside the server rail. The left sidebar lists `#replies` and `#mentions`. A fixed channel header keeps search and history controls available while the feed scrolls. **Authors** toggles the right sidebar, which lists the senders in the selected channel. Use **Back to Discord** or press `@` again to return to your previous view.

The plugin keeps each account's direct pings on this device. The channels show the sender, message, source, and a link to the original. New pings arrive while Sunbird is running. **Refresh** and **Load older** fetch mention history from Discord. Search, source and author filters apply to the selected channel. Pings appear newest first by default. The sort control can reverse the order.

## Install

Version 1.6 requires a Sunbird desktop loader with the `ui.open-server` capability. Start Sunbird with the matching loader, then install or update `who-pinged-me.wasm` under **Plugins → Install from file**. The current Linux x86-64 build is included in the distribution. Your saved pings continue to use the same local storage.

## Build

From the Sunbird checkout:

```sh
cargo build --release -p phoenix-loader
cargo run -p plugin-pack -- plugins/who-pinged-me --out target/plugins
```
