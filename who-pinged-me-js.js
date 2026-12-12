// @description Shows your pings locally in native server channels. made by ree
// @version 2.1.1
// @author ree
// @platform desktop
// @permissions gateway messages discord-read discord-write

(() => {
    "use strict";

    const { discord, gateway, messages, settings, storage, ui } = phoenix;
    const maxPings = 500;
    const pageSize = 100;
    const discordEpoch = 1_420_070_400_000n;
    const localWorkerBit = 1n << 21n;
    let active = true;
    let account = null;
    let accountLookup;
    let pending = [];
    let inbox = null;
    let navigation = 0;
    let pings = new Map();
    let history = newHistory();

    const options = settings.define({
        serverId: {
            type: "text", title: "Server ID", default: "",
            description: "An existing server with #replies and #mentions. Copies are local.",
            onChange: () => { navigation++; clearInbox(); },
        },
        nativeSource: {
            type: "select", title: "Sources", default: "all",
            options: [
                { value: "all", label: "All sources" },
                { value: "servers", label: "Servers" },
                { value: "dm", label: "Direct messages" },
            ],
            onChange: redrawSafely,
        },
        nativeAuthorId: {
            type: "text", title: "Author ID", default: "",
            description: "Leave empty to show every author.", onChange: redrawSafely,
        },
        nativeNewestFirst: {
            type: "switch", title: "Newest first in native channels", default: true,
            onChange: redrawSafely,
        },
        openReplies: { type: "button", title: "Open #replies", onPress: () => run(() => open("replies")) },
        openMentions: { type: "button", title: "Open #mentions", onPress: () => run(() => open("mentions")) },
        loadOlder: { type: "button", title: "Load older pings", onPress: () => run(loadOlder) },
    });

    function run(action) {
        Promise.resolve().then(() => active && action()).catch(error => {
            if (active) ui.toast(error?.message || String(error));
        });
    }

    function id(value) {
        return typeof value === "string" && /^[1-9]\d{0,19}$/.test(value)
            && (value.length < 20 || value <= "18446744073709551615") ? value : null;
    }

    function sortNewest(a, b) {
        return b.id.length - a.id.length || (a.id < b.id ? 1 : a.id > b.id ? -1 : 0);
    }

    function newHistory() {
        return { busy: false, retryAt: 0, before: null, more: true };
    }

    function storageKey() {
        return "pings:" + account;
    }

    function setAccount(next) {
        if (!active || !next || next === account) return;
        navigation++;
        clearInbox();
        account = next;
        history = newHistory();
        const saved = storage.get(storageKey());
        pings = new Map((Array.isArray(saved) ? saved : [])
            .filter(ping => ping && id(ping.id) && id(ping.channel) && id(ping.author))
            .map(ping => [ping.id, ping]));
        const queued = pending;
        pending = [];
        collect(queued);
    }

    async function getAccount() {
        if (account) return account;
        if (!accountLookup) {
            accountLookup = discord.me().then(user => {
                if (active && !account) setAccount(id(user?.id));
            }).finally(() => { accountLookup = null; });
        }
        await accountLookup;
        return account;
    }

    function getPing(message, prior) {
        const key = id(message?.id);
        const author = id(message?.author?.id) || prior?.author;
        const channel = id(message?.channel_id) || prior?.channel;
        const mentions = message?.mentions;
        if (!key || !author || !channel || !account || author === account || inbox?.ids.has(channel)) return null;
        if (Array.isArray(mentions)) {
            if (!mentions.some(user => id(user?.id) === account)) return null;
        } else if (!prior) {
            return null;
        }
        const reply = message.referenced_message;
        return {
            id: key, channel, author,
            guild: id(message.guild_id) || prior?.guild || null,
            name: message.member?.nick || message.author?.global_name || message.author?.username || prior?.name || author,
            content: typeof message.content === "string" ? Array.from(message.content).slice(0, 500).join("") : prior?.content || "",
            replyTo: id(message.message_reference?.message_id) || id(reply?.id) || prior?.replyTo || null,
            replyName: reply?.member?.nick || reply?.author?.global_name || reply?.author?.username || prior?.replyName || null,
            quote: typeof reply?.content === "string" ? Array.from(reply.content).slice(0, 300).join("") : prior?.quote || "",
        };
    }

    function collect(incoming, backfill = false) {
        let changed = false;
        for (const message of incoming) {
            const old = pings.get(id(message?.id));
            let ping = getPing(message, old);
            if (!ping) continue;
            if (backfill && old) {
                ping = { ...old, replyTo: old.replyTo || ping.replyTo, replyName: old.replyName || ping.replyName, quote: old.quote || ping.quote };
            }
            if (!old || JSON.stringify(old) !== JSON.stringify(ping)) {
                pings.set(ping.id, ping);
                changed = true;
            }
        }
        if (changed) {
            const recent = [...pings.values()].sort(sortNewest).slice(0, maxPings);
            pings = new Map(recent.map(ping => [ping.id, ping]));
            storage.set(storageKey(), recent);
            redrawSafely();
        }
    }

    function receive(message) {
        if (!active) return;
        if (account) {
            collect([message]);
            return;
        }
        pending.push(message);
        if (pending.length > pageSize) pending.shift();
        getAccount().catch(() => {});
    }

    function clearInbox() {
        const old = inbox;
        inbox = null;
        if (!old) return;
        for (const [channel, rows] of old.rows) {
            for (const entry of rows) messages.deleteLocal(channel, entry.localId);
        }
    }

    function body(ping) {
        const location = ping.guild || "@me";
        const channel = "https://discord.com/channels/" + location + "/" + ping.channel;
        const lines = ["[Source " + (ping.guild ? "channel" : "DM") + "](" + channel + ")"];
        if (ping.replyTo) {
            lines.push("Replying to " + (ping.replyName || "a message"));
            if (ping.quote) lines.push(...ping.quote.split(/\r?\n/).map(line => "> " + line));
        }
        lines.push(ping.content || "Message has no text", "[Open original](" + channel + "/" + ping.id + ")");
        return lines.join("\n");
    }

    function addCopy(channel, guild, entry) {
        const originalId = BigInt(entry.id);
        const originalTime = Number((originalId >> 22n) + discordEpoch);
        const timestamp = new Date(originalTime).toISOString();
        // Change a worker bit so the copy has its own ID without changing its date.
        const localId = (originalId ^ localWorkerBit).toString();
        if (gateway.messageCreate && phoenix.enqueue) {
            try {
                phoenix.enqueue(gateway.messageCreate, {
                    id: localId, nonce: localId, channel_id: channel, guild_id: guild,
                    content: entry.content, timestamp, edited_timestamp: null,
                    type: 0, flags: 64, tts: false, mention_everyone: false, pinned: false,
                    mentions: [], mention_roles: [], attachments: [], embeds: [], components: [],
                    author: {
                        id: "0", username: entry.name, global_name: entry.name,
                        discriminator: "0000", avatar: null, bot: true, public_flags: 0,
                    },
                });
                return localId;
            } catch {
                // The gateway may refuse URLs the client has not seen, including ones in old history.
            }
        }
        const time = Math.floor(originalTime / 1000);
        return messages.addLocal(channel, "Originally sent <t:" + time + ":f>\n" + entry.content,
            { author: entry.name, guildId: guild });
    }

    function redraw() {
        if (!inbox) return;
        const author = id(options.nativeAuthorId.trim());
        const selected = [...pings.values()].filter(ping => !inbox.ids.has(ping.channel)
            && (!author || ping.author === author)
            && (options.nativeSource !== "servers" || ping.guild)
            && (options.nativeSource !== "dm" || !ping.guild));
        selected.sort(sortNewest);
        if (!options.nativeNewestFirst) selected.reverse();
        for (const kind of ["replies", "mentions"]) {
            const channel = inbox.channels[kind];
            const entries = selected.filter(ping => Boolean(ping.replyTo) === (kind === "replies"))
                .map(ping => ({ id: ping.id, name: ping.name, content: body(ping) }));
            const rows = inbox.rows.get(channel);
            let prefix = 0;
            while (prefix < rows.length && prefix < entries.length
                && rows[prefix].id === entries[prefix].id && rows[prefix].name === entries[prefix].name
                && rows[prefix].content === entries[prefix].content) prefix++;
            while (rows.length > prefix) {
                messages.deleteLocal(channel, rows[rows.length - 1].localId);
                rows.pop();
            }
            for (const entry of entries.slice(prefix)) {
                const localId = addCopy(channel, inbox.guild, entry);
                rows.push({ ...entry, localId });
            }
        }
    }

    function redrawSafely() {
        if (!active) return;
        try { redraw(); } catch {
            ui.toast("Sunbird couldn't display local messages in this build.");
        }
    }

    async function refresh(older) {
        const current = history;
        if (current.busy || Date.now() < current.retryAt || (older && !current.more)) return;
        current.busy = true;
        current.retryAt = Date.now() + 10_000;
        try {
            const before = older && current.before ? "&before=" + current.before : "";
            const response = await discord.get("/users/@me/mentions?limit=" + pageSize + "&roles=false&everyone=false" + before);
            if (!active || history !== current) return;
            if (response.status === 429) {
                const delay = Number(response.json()?.retry_after) || 60;
                current.retryAt = Date.now() + Math.min(86_400, Math.max(1, delay)) * 1_000;
                throw new Error("Discord asked us to wait before refreshing.");
            }
            if (!response.ok) throw new Error("Couldn't read mention history (HTTP " + response.status + ").");
            const page = response.json();
            if (!Array.isArray(page)) throw new Error("Discord returned an unreadable history page.");
            const oldest = page.filter(message => id(message?.id)).sort(sortNewest).at(-1)?.id;
            const advanced = oldest && (!current.before || sortNewest({ id: oldest }, { id: current.before }) > 0);
            if (advanced) current.before = oldest;
            if (!older || advanced) current.more = page.length === pageSize;
            else current.more = false;
            collect(page, true);
        } finally {
            current.busy = false;
        }
    }

    async function loadOlder() {
        if (!await getAccount()) throw new Error("Sign in to Discord first.");
        if (!history.more) throw new Error("No older pings are available.");
        await refresh(true);
    }

    async function open(kind) {
        const user = await getAccount();
        if (!user) throw new Error("Sign in to Discord first.");
        const guild = id(options.serverId.trim());
        if (!guild) throw new Error("Enter your Server ID in Who Pinged Me settings.");
        const request = ++navigation;
        const response = await discord.get("/guilds/" + guild + "/channels");
        if (!active || request !== navigation || account !== user) return;
        if (!response.ok) throw new Error("Couldn't read the configured server (HTTP " + response.status + ").");
        const list = response.json();
        if (!Array.isArray(list)) throw new Error("Discord returned an unreadable channel list.");
        const channels = {};
        for (const name of ["replies", "mentions"]) {
            const matches = list.filter(channel => channel?.type === 0 && channel.name === name && id(channel.id));
            if (matches.length !== 1) throw new Error("Set up exactly one text channel named #" + name + " on that server.");
            channels[name] = matches[0].id;
        }
        clearInbox();
        const ids = new Set(Object.values(channels));
        inbox = { guild, channels, ids, rows: new Map([...ids].map(channel => [channel, []])) };
        redraw();
        try {
            await discord.command("select_channel", { guild_id: guild, channel_id: channels[kind] });
        } catch {
            if (!active || request !== navigation || account !== user) return;
            if (!ui.openUrl) throw new Error("Open #" + kind + " from the configured server.");
            ui.openUrl("discord://-/channels/" + guild + "/" + channels[kind]);
        }
        if (active && request === navigation && account === user) await refresh(false);
    }

    if (gateway.messageCreate) phoenix.on(gateway.messageCreate, receive);
    if (gateway.messageUpdate) phoenix.on(gateway.messageUpdate, receive);
    if (gateway.ready) phoenix.on(gateway.ready, () => { if (!account) getAccount().catch(() => {}); });
    phoenix.onAccountSwitch(setAccount);
    ui.addServerListButton?.({ label: "@", onPress: () => run(() => open("replies")) });
    phoenix.onUnload(() => {
        active = false;
        navigation++;
        pending = [];
        clearInbox();
    });
    getAccount().catch(() => {});
})();
