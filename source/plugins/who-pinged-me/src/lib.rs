mod history;
mod native;

use std::{
   cell::RefCell,
   collections::{
      HashMap,
      HashSet,
   },
};

use exports::sunbird::plugin::ui_handler::Event as UiEvent;
use history::{
   Channel,
   Ping,
   excerpt,
   remember,
};
use sunbird::plugin::{
   discord::get,
   gateway::{
      Filter,
      Payload,
      Subscription,
      subscribe,
   },
   host::{
      current_user,
      now,
   },
   json::{
      Kind,
      Value,
   },
   log::{
      Level,
      write,
   },
   storage,
   types::Place,
   ui::{
      Align,
      Button,
      ButtonStyle,
      Component,
      Image,
      Input,
      InputStyle,
      Mounted,
      Node,
      Select,
      SelectEntry,
      Space,
      Stack,
      Text,
      TextStyle,
      UiError,
      mount,
      open_server,
      open_url,
      toast,
   },
};
use sunbird_sdk::{
   Event,
   Slot,
};

const PAGE_SIZE: usize = 20;
const REFRESH_DELAY: u64 = 10_000;
const MAX_QUOTE_LENGTH: usize = 300;

#[derive(sunbird_sdk::Settings)]
struct Options {
   #[setting(
      key = "serverId",
      title = "Server ID",
      description = "An existing server with #replies and #mentions. Copies appear only in this \
                     client.",
      default = ""
   )]
   server_id:           String,
   #[setting(
      key = "nativeSource",
      title = "Native channel source filter",
      description = "Use all, servers, or dm.",
      default = "all"
   )]
   native_source:       String,
   #[setting(
      key = "nativeAuthorId",
      title = "Native channel author ID filter",
      description = "Leave empty to include all authors.",
      default = ""
   )]
   native_author_id:    String,
   #[setting(
      key = "nativeNewestFirst",
      title = "Newest first in native channels",
      description = "Reverse the order of the local copies in the channel.",
      default = false
   )]
   native_newest_first: bool,
}

#[derive(sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
struct Saved {
   pings: Vec<Ping>,
}

struct Inbox {
   _mounted:       Mounted,
   replies:        Node,
   mentions:       Node,
   root:           Node,
   title:          Node,
   authors_toggle: Node,
   author_filter:  Node,
   source_filter:  Node,
   feed:           Node,
   messages:       Node,
   authors:        Option<Node>,
}

#[derive(Default)]
struct State {
   account:        Option<u64>,
   inbox:          Option<Inbox>,
   native:         Option<native::Inbox>,
   channel:        Channel,
   query:          String,
   show_authors:   bool,
   oldest_first:   bool,
   source_filter:  Source,
   author_filter:  Option<u64>,
   links:          HashMap<u32, String>,
   next_link:      u32,
   pings:          Vec<Ping>,
   names:          HashMap<(bool, u64), String>,
   checked_refs:   HashSet<u64>,
   busy:           bool,
   retry_at:       u64,
   generation:     u64,
   oldest:         Option<u64>,
   more:           bool,
   status:         String,
   _subscriptions: Vec<Subscription>,
   rail:           Option<(Node, Mounted)>,
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Source {
   #[default]
   All,
   Servers,
   Direct,
}

impl Source {
   fn key(self) -> &'static str {
      match self {
         Self::All => "all",
         Self::Servers => "servers",
         Self::Direct => "direct",
      }
   }

   fn matches(self, ping: &Ping) -> bool {
      match self {
         Self::All => true,
         Self::Servers => ping.guild.is_some(),
         Self::Direct => ping.guild.is_none(),
      }
   }
}

fn select(entries: &[(&str, &str)], selected: &str) -> Select {
   Select {
      entries:  entries
         .iter()
         .map(|(value, label)| {
            SelectEntry {
               value: (*value).to_owned(),
               label: (*label).to_owned(),
            }
         })
         .collect(),
      selected: Some(selected.to_owned()),
   }
}

fn source_options(source: Source) -> Select {
   select(
      &[
         ("all", "All sources"),
         ("servers", "Servers only"),
         ("direct", "DMs only"),
      ],
      source.key(),
   )
}

fn author_options(pings: &[Ping], channel: Channel, selected: Option<u64>) -> Select {
   let mut seen = HashSet::new();
   let mut authors = pings
      .iter()
      .filter(|ping| ping.channel() == channel && seen.insert(ping.author))
      .collect::<Vec<_>>();
   authors.sort_unstable_by(|a, b| {
      a.author_name
         .to_lowercase()
         .cmp(&b.author_name.to_lowercase())
         .then(a.author.cmp(&b.author))
   });
   let mut options = select(&[("all", "All authors")], "all");
   options.entries.extend(authors.into_iter().map(|ping| {
      SelectEntry {
         value: ping.author.to_string(),
         label: ping.author_name.clone(),
      }
   }));
   if let Some(author) = selected.filter(|id| seen.contains(id)) {
      options.selected = Some(author.to_string());
   }
   options
}

impl State {
   fn select_rail(&self, active: bool) {
      if let Some((tile, _mounted)) = &self.rail
         && let Err(error) = tile.update(&button("@", active))
      {
         write(Level::Warn, error.name());
      }
   }
}

thread_local! {
   static STATE: RefCell<State> = RefCell::new(State::default());
}

const OPEN: u32 = 1;
const REFRESH: u32 = 4;
const OLDER: u32 = 5;
const REPLIES: u32 = 6;
const MENTIONS: u32 = 7;
const SEARCH: u32 = 8;
const BACK: u32 = 9;
const AUTHORS: u32 = 10;
const SOURCE: u32 = 11;
const AUTHOR: u32 = 12;
const SORT: u32 = 13;
const RESET_FILTERS: u32 = 14;
const FIRST_LINK: u32 = 100;

fn sync_account() -> Option<u64> {
   let account = current_user();
   let previous = STATE.with_borrow_mut(|state| {
      if state.account == account {
         return None;
      }
      let previous = state.inbox.take();
      if let Some(native) = state.native.take() {
         native.clear();
      }
      state.select_rail(false);
      state.account = account;
      state.pings = account
         .and_then(|id| storage::get(&format!("pings:{id}")))
         .and_then(|text| Saved::parse(&text))
         .map_or_else(Vec::new, |saved| saved.pings);
      state.pings.sort_unstable_by(|a, b| b.id.cmp(&a.id));
      state.pings.dedup_by_key(|ping| ping.id);
      state.pings.truncate(history::MAX_PINGS);
      state.names.clear();
      state.checked_refs.clear();
      state.links.clear();
      state.busy = false;
      state.retry_at = 0;
      state.generation += 1;
      state.oldest = None;
      state.more = true;
      state.status.clear();
      previous
   });
   drop(previous);
   account
}

fn save(state: &State) {
   let Some(account) = state.account else { return };
   let saved = Saved {
      pings: state.pings.clone(),
   };
   if storage::set(&format!("pings:{account}"), &saved.to_json()).is_err() {
      write(Level::Warn, "who-pinged-me: couldn't save mention history");
   }
}

fn id(json: &Value, key: &str) -> Option<u64> {
   json.get(key)?.unsigned()
}

fn text(json: &Value, key: &str) -> Option<String> {
   json.get(key)?.text().filter(|text| !text.is_empty())
}

fn reply_to(json: &Value) -> Option<u64> {
   json
      .get("message_reference")
      .as_ref()
      .and_then(|reference| id(reference, "message_id"))
      .or_else(|| {
         json
            .get("referenced_message")
            .as_ref()
            .and_then(|message| id(message, "id"))
      })
}

fn ping(json: &Value, me: u64) -> Option<Ping> {
   // A mention-looking string can be escaped or inside a code block. Discord's
   // recipient list also includes replies that actually pinged their author.
   let mentions_me = json
      .get("mentions")?
      .items()
      .iter()
      .any(|user| id(user, "id") == Some(me));
   let author = json.get("author")?;
   let author_id = id(&author, "id")?;
   if !history::direct_mention(author_id, me, mentions_me) {
      return None;
   }
   let author_name = json
      .get("member")
      .and_then(|member| text(&member, "nick"))
      .or_else(|| text(&author, "global_name"))
      .or_else(|| text(&author, "username"))
      .unwrap_or_else(|| author_id.to_string());
   let avatar = avatar_url(author_id, text(&author, "avatar").as_deref());
   let reply_to = reply_to(json);
   let replied_message = json
      .get("referenced_message")
      .filter(|message| message.kind() == Kind::Object);
   let reply_author = replied_message.as_ref().and_then(|message| {
      let author = message.get("author")?;
      message
         .get("member")
         .and_then(|member| text(&member, "nick"))
         .or_else(|| text(&author, "global_name"))
         .or_else(|| text(&author, "username"))
   });
   let reply_content = replied_message
      .as_ref()
      .and_then(|message| text(message, "content"))
      .map(|content| excerpt(&content).chars().take(MAX_QUOTE_LENGTH).collect());
   Some(Ping {
      id: id(json, "id")?,
      channel: id(json, "channel_id")?,
      guild: id(json, "guild_id"),
      author: author_id,
      author_name,
      avatar,
      content: excerpt(&text(json, "content").unwrap_or_default()),
      timestamp: text(json, "timestamp").unwrap_or_default(),
      reply_to,
      reply_author,
      reply_content,
   })
}

fn avatar_url(user: u64, hash: Option<&str>) -> Option<String> {
   Some(match hash {
      Some(hash) => {
         let extension = if hash.starts_with("a_") { "gif" } else { "png" };
         format!("https://cdn.discordapp.com/avatars/{user}/{hash}.{extension}?size=64")
      },
      None => {
         format!(
            "https://cdn.discordapp.com/embed/avatars/{}.png",
            (user >> 22) % 6
         )
      },
   })
}

fn stack(row: bool, gap: Space) -> Result<Node, UiError> {
   let stack = Stack {
      gap,
      align: Align::Start,
      wrap: false,
   };
   Node::create(
      0,
      &if row {
         Component::Row(stack)
      } else {
         Component::Column(stack)
      },
   )
}

fn fill_column(gap: Space) -> Result<Node, UiError> {
   Node::create(
      0,
      &Component::Column(Stack {
         gap,
         align: Align::Stretch,
         wrap: false,
      }),
   )
}

fn text_component(value: impl Into<String>, style: TextStyle) -> Component {
   Component::Text(Text {
      value: value.into(),
      style,
      color: None,
   })
}

fn label(value: impl Into<String>, style: TextStyle) -> Result<Node, UiError> {
   Node::create(0, &text_component(value, style))
}

fn button(label: impl Into<String>, active: bool) -> Component {
   Component::Button(Button {
      label: label.into(),
      icon: None,
      style: ButtonStyle::Secondary,
      active,
      disabled: false,
   })
}

fn channel_name(channel: Channel) -> &'static str {
   match channel {
      Channel::Replies => "# replies",
      Channel::Mentions => "# mentions",
   }
}

fn avatar(url: &str, size: u32) -> Result<Node, UiError> {
   Node::create(
      0,
      &Component::Image(Image {
         url:    url.to_owned(),
         width:  size,
         height: size,
      }),
   )
}

fn timestamp(ping: &Ping) -> String {
   ping
      .timestamp
      .get(..16)
      .unwrap_or(&ping.timestamp)
      .replace('T', " ")
}

fn day(ping: &Ping) -> Option<&str> {
   let (day, _) = ping.timestamp.split_once('T')?;
   Some(day)
}

fn same_group(previous: &Ping, next: &Ping) -> bool {
   const FIVE_MINUTES: u64 = 5 * 60 * 1000;
   previous.author == next.author
      && previous.channel == next.channel
      && day(previous).is_some_and(|date| Some(date) == day(next))
      && (previous.id >> 22).abs_diff(next.id >> 22) <= FIVE_MINUTES
}

fn message_group(ping: &Ping, location: &str) -> Result<(Node, Node), UiError> {
   let row = stack(true, Space::Md)?;
   if let Some(url) = &ping.avatar {
      row.insert(&avatar(url, 36)?, None);
   }
   let body = fill_column(Space::Xs)?;
   let metadata = stack(true, Space::Sm)?;
   metadata.insert(&label(&ping.author_name, TextStyle::Heading)?, None);
   let time = timestamp(ping);
   if !time.is_empty() {
      metadata.insert(&label(format!("{time} UTC"), TextStyle::Muted)?, None);
   }
   body.insert(&metadata, None);
   body.insert(&label(location, TextStyle::Muted)?, None);
   row.insert(&body, None);
   Ok((row, body))
}

fn draw_ping(ping: &Ping, tag: u32, continuation: bool) -> Result<Node, UiError> {
   let contents = fill_column(Space::None)?;
   if let Some(reply) = ping.reply_to {
      let author = ping.reply_author.as_deref().unwrap_or("a message");
      contents.insert(
         &label(format!("↪ Replying to {author}"), TextStyle::Muted)?,
         None,
      );
      let quote = ping
         .reply_content
         .clone()
         .unwrap_or_else(|| format!("Original message {reply}"));
      contents.insert(&label(quote, TextStyle::Muted)?, None);
   }
   let message = if ping.content.is_empty() {
      "Message has no text"
   } else {
      &ping.content
   };
   contents.insert(&label(message, TextStyle::Body)?, None);
   if continuation && let Some(time) = ping.timestamp.get(11..16) {
      contents.insert(&label(time, TextStyle::Muted)?, None);
   }
   let line = stack(true, Space::Md)?;
   line.insert(&contents, None);
   let mut link = button("Original ↗", false);
   if let Component::Button(button) = &mut link {
      button.style = ButtonStyle::Ghost;
   }
   line.insert(&Node::create(tag, &link)?, None);
   Ok(line)
}

fn author_list(pings: &[Ping], channel: Channel) -> Result<Node, UiError> {
   let panel = stack(false, Space::Sm)?;
   let mut seen = HashSet::new();
   let authors = pings
      .iter()
      .filter(|ping| ping.channel() == channel && seen.insert(ping.author))
      .collect::<Vec<_>>();
   panel.insert(
      &label(format!("Authors · {}", authors.len()), TextStyle::Label)?,
      None,
   );
   if authors.is_empty() {
      panel.insert(&label("No authors yet", TextStyle::Muted)?, None);
   }
   for ping in authors {
      let row = stack(true, Space::Sm)?;
      if let Some(url) = &ping.avatar {
         row.insert(&avatar(url, 26)?, None);
      }
      row.insert(&label(&ping.author_name, TextStyle::Body)?, None);
      panel.insert(&row, None);
   }
   Ok(panel)
}

fn ping_location(names: &HashMap<(bool, u64), String>, ping: &Ping) -> String {
   if let Some(guild) = ping.guild {
      let server = names
         .get(&(true, guild))
         .cloned()
         .unwrap_or_else(|| format!("Server {guild}"));
      let name = names
         .get(&(false, ping.channel))
         .cloned()
         .unwrap_or_else(|| ping.channel.to_string());
      format!("{server} · #{name}")
   } else {
      names.get(&(false, ping.channel)).map_or_else(
         || format!("DM · {}", ping.channel),
         |name| format!("DM · {name}"),
      )
   }
}

fn redraw_native() {
   if let Err(error) = STATE.with_borrow_mut(|state| native::Inbox::redraw(state, &Options::load()))
   {
      write(Level::Warn, &error);
   }
}

fn redraw() -> Result<(), UiError> {
   STATE.with_borrow_mut(|state| {
      let Some(inbox) = &mut state.inbox else {
         return Ok(());
      };
      let channel = state.channel;
      inbox
         .title
         .update(&text_component(channel_name(channel), TextStyle::Heading))?;
      inbox
         .authors_toggle
         .update(&button("Authors", state.show_authors))?;
      let replies = state
         .pings
         .iter()
         .filter(|p| p.channel() == Channel::Replies)
         .count();
      let mentions = state.pings.len() - replies;
      inbox.replies.update(&button(
         format!("# replies ({replies})"),
         channel == Channel::Replies,
      ))?;
      inbox.mentions.update(&button(
         format!("# mentions ({mentions})"),
         channel == Channel::Mentions,
      ))?;

      if state.author_filter.is_some_and(|author| {
         !state
            .pings
            .iter()
            .any(|ping| ping.channel() == channel && ping.author == author)
      }) {
         state.author_filter = None;
      }
      inbox.author_filter.update_select(&author_options(
         &state.pings,
         channel,
         state.author_filter,
      ))?;
      let filtered = state.source_filter != Source::All || state.author_filter.is_some();
      let query = state.query.trim().to_lowercase();
      let mut links = HashMap::new();
      let mut tag = state.next_link.max(FIRST_LINK);
      let feed = fill_column(Space::Lg)?;
      if !state.status.is_empty() && state.status != "Updated" {
         feed.insert(&label(&state.status, TextStyle::Muted)?, None);
      }

      let mut pings = state
         .pings
         .iter()
         .filter(|ping| {
            ping.channel() == channel
               && state.source_filter.matches(ping)
               && state
                  .author_filter
                  .is_none_or(|author| ping.author == author)
         })
         .collect::<Vec<_>>();
      if state.oldest_first {
         pings.reverse();
      }
      let mut previous = None::<&Ping>;
      let mut group = None::<Node>;
      for ping in pings {
         let source = ping_location(&state.names, ping);
         if !query.is_empty()
            && ![
               ping.author_name.as_str(),
               &ping.content,
               &source,
               ping.reply_content.as_deref().unwrap_or_default(),
            ]
            .into_iter()
            .any(|text| text.to_lowercase().contains(&query))
         {
            continue;
         }
         if let Some(date) = day(ping).filter(|date| previous.and_then(day) != Some(*date)) {
            let divider = stack(false, Space::Xs)?;
            divider.insert(&label(date, TextStyle::Label)?, None);
            divider.insert(&Node::create(0, &Component::Divider)?, None);
            feed.insert(&divider, None);
         }
         let continuation = previous.is_some_and(|previous| same_group(previous, ping));
         if !continuation {
            let (row, body) = message_group(ping, &source)?;
            feed.insert(&row, None);
            group = Some(body);
         }
         if let Some(group) = &group {
            group.insert(&draw_ping(ping, tag, continuation)?, None);
         }
         previous = Some(ping);
         links.insert(tag, ping.url());
         tag = tag.checked_add(1).unwrap_or(FIRST_LINK);
      }
      if links.is_empty() {
         let empty = if query.is_empty() && !filtered {
            "No pings in this channel yet."
         } else {
            "No matching messages."
         };
         if query.is_empty() && !filtered {
            feed.insert(
               &label(
                  format!("Welcome to {}", channel_name(channel)),
                  TextStyle::Heading,
               )?,
               None,
            );
         }
         feed.insert(&label(empty, TextStyle::Muted)?, None);
      }
      let authors = state
         .show_authors
         .then(|| author_list(&state.pings, channel))
         .transpose()?;
      inbox.feed.insert(&feed, Some(&inbox.messages));
      inbox.feed.remove(&inbox.messages);
      inbox.messages = feed;
      if let Some(previous) = inbox.authors.take() {
         inbox.root.remove(&previous);
      }
      if let Some(authors) = &authors {
         inbox.root.insert(authors, None);
      }
      inbox.authors = authors;
      state.links = links;
      state.next_link = tag;
      Ok(())
   })
}

fn close_inbox() {
   let inbox = STATE.with_borrow_mut(|state| {
      state.links.clear();
      state.select_rail(false);
      state.inbox.take()
   });
   drop(inbox);
}

fn build_inbox() -> Result<Inbox, UiError> {
   let root = stack(true, Space::None)?;
   let sidebar = stack(false, Space::Xs)?;
   let replies = Node::create(REPLIES, &button(channel_name(Channel::Replies), true))?;
   let mentions = Node::create(MENTIONS, &button(channel_name(Channel::Mentions), false))?;
   sidebar.insert(&label("Text channels", TextStyle::Label)?, None);
   sidebar.insert(&replies, None);
   sidebar.insert(&mentions, None);
   sidebar.insert(&Node::create(0, &Component::Divider)?, None);
   sidebar.insert(
      &Node::create(BACK, &button("Back to Discord", false))?,
      None,
   );

   let title = label(channel_name(Channel::Replies), TextStyle::Heading)?;
   let search = Node::create(
      SEARCH,
      &Component::Input(Input {
         initial:     String::new(),
         placeholder: "Search channel".to_owned(),
         style:       InputStyle::Search,
         multiline:   false,
      }),
   )?;
   let actions = stack(true, Space::Xs)?;
   let authors_toggle = Node::create(AUTHORS, &button("Authors", true))?;
   actions.insert(&Node::create(REFRESH, &button("Refresh", false))?, None);
   actions.insert(&Node::create(OLDER, &button("Load older", false))?, None);
   actions.insert(&authors_toggle, None);
   let header = stack(true, Space::Sm)?;
   header.insert(&title, None);
   header.insert(&actions, None);
   header.insert(&search, None);
   let filters = stack(true, Space::Sm)?;
   let sources = Node::create_select(SOURCE, &source_options(Source::All))?;
   let authors = Node::create_select(AUTHOR, &author_options(&[], Channel::Replies, None))?;
   let sort = Node::create_select(
      SORT,
      &select(
         &[("newest", "Newest first"), ("oldest", "Oldest first")],
         "newest",
      ),
   )?;
   filters.insert(&sources, None);
   filters.insert(&authors, None);
   filters.insert(&sort, None);
   filters.insert(
      &Node::create(RESET_FILTERS, &button("Clear filters", false))?,
      None,
   );
   header.insert(&filters, None);
   let feed = fill_column(Space::None)?;
   let messages = fill_column(Space::Lg)?;
   feed.insert(&messages, None);
   root.insert(&sidebar, None);
   root.insert(&header, None);
   root.insert(&feed, None);
   let mounted = open_server("Who Pinged Me", &root)?;
   Ok(Inbox {
      _mounted: mounted,
      replies,
      mentions,
      root,
      title,
      authors_toggle,
      author_filter: authors,
      source_filter: sources,
      feed,
      messages,
      authors: None,
   })
}

async fn load_names(me: u64) {
   let (channels, mut guilds, mut replies, unresolved) = STATE.with_borrow_mut(|state| {
      let found = state.pings.iter().take(PAGE_SIZE);
      let mut channels = Vec::new();
      let mut guilds = Vec::new();
      let mut replies = Vec::new();
      for ping in found {
         if !state.names.contains_key(&(false, ping.channel)) && !channels.contains(&ping.channel) {
            channels.push(ping.channel);
         }
         if let Some(guild) = ping.guild
            && !state.names.contains_key(&(true, guild))
            && !guilds.contains(&guild)
         {
            guilds.push(guild);
         }
         if ping.reply_to.is_some() && (ping.reply_author.is_none() || ping.reply_content.is_none())
         {
            replies.push((ping.id, ping.channel, ping.reply_to.unwrap_or_default()));
         }
      }
      let unresolved = state
         .pings
         .iter()
         .filter(|ping| ping.reply_to.is_none() && !state.checked_refs.contains(&ping.id))
         .take(PAGE_SIZE)
         .map(|ping| (ping.id, ping.channel))
         .collect::<Vec<_>>();
      (channels, guilds, replies, unresolved)
   });

   // Resolve names only for recent messages so a large history stays quick.
   for channel in channels.into_iter().take(PAGE_SIZE) {
      if current_user() != Some(me) {
         return;
      }
      let Ok(response) = get(format!("/channels/{channel}")).await else {
         continue;
      };
      if response.status != 200 {
         continue;
      }
      let Some(json) = Value::parse(&response.body) else {
         continue;
      };
      let guild = id(&json, "guild_id");
      STATE.with_borrow_mut(|state| {
         if state.account != Some(me) {
            return;
         }
         if let Some(name) = text(&json, "name") {
            state.names.insert((false, channel), name);
         }
         if let Some(guild) = guild {
            if !state.names.contains_key(&(true, guild)) && !guilds.contains(&guild) {
               guilds.push(guild);
            }
            let mut changed = false;
            for ping in state
               .pings
               .iter_mut()
               .filter(|ping| ping.channel == channel && ping.guild.is_none())
            {
               ping.guild = Some(guild);
               changed = true;
            }
            if changed {
               save(state);
            }
         }
      });
   }
   for guild in guilds.into_iter().take(PAGE_SIZE) {
      if current_user() != Some(me) {
         return;
      }
      let Ok(response) = get(format!("/guilds/{guild}")).await else {
         continue;
      };
      if response.status != 200 {
         continue;
      }
      let Some(json) = Value::parse(&response.body) else {
         continue;
      };
      if let Some(name) = text(&json, "name") {
         STATE.with_borrow_mut(|state| {
            if state.account == Some(me) {
               state.names.insert((true, guild), name);
            }
         });
      }
   }
   // The mention-history endpoint can omit reply metadata. Fetch each message
   // once so replies are classified from Discord's full message object.
   for (ping_id, channel_id) in unresolved {
      if current_user() != Some(me) {
         return;
      }
      let Ok(response) = get(format!("/channels/{channel_id}/messages/{ping_id}")).await else {
         continue;
      };
      if response.status != 200 {
         continue;
      }
      let Some(json) = Value::parse(&response.body) else {
         continue;
      };
      STATE.with_borrow_mut(|state| {
         if state.account == Some(me) {
            state.checked_refs.insert(ping_id);
         }
      });
      let Some(reply_id) = reply_to(&json) else {
         continue;
      };
      let referenced = json
         .get("referenced_message")
         .filter(|message| message.kind() == Kind::Object);
      let author = referenced
         .as_ref()
         .and_then(|message| message.get("author"));
      let reply_author = author.as_ref().and_then(|author| {
         referenced
            .as_ref()
            .and_then(|message| message.get("member"))
            .and_then(|member| text(&member, "nick"))
            .or_else(|| text(author, "global_name"))
            .or_else(|| text(author, "username"))
      });
      let reply_content = referenced
         .as_ref()
         .and_then(|message| text(message, "content"))
         .map(|content| excerpt(&content).chars().take(MAX_QUOTE_LENGTH).collect());
      STATE.with_borrow_mut(|state| {
         if state.account != Some(me) {
            return;
         }
         if let Some(ping) = state.pings.iter_mut().find(|ping| ping.id == ping_id) {
            ping.reply_to = Some(reply_id);
            ping.reply_author = reply_author;
            ping.reply_content = reply_content;
            if ping.reply_author.is_none() || ping.reply_content.is_none() {
               replies.push((ping_id, channel_id, reply_id));
            }
         }
         save(state);
      });
   }
   for (ping_id, channel_id, reply_id) in replies.into_iter().take(PAGE_SIZE) {
      if current_user() != Some(me) {
         return;
      }
      let Ok(response) = get(format!("/channels/{channel_id}/messages/{reply_id}")).await else {
         continue;
      };
      if response.status != 200 {
         continue;
      }
      let Some(json) = Value::parse(&response.body) else {
         continue;
      };
      let author = json.get("author");
      let reply_author = author.as_ref().and_then(|author| {
         json
            .get("member")
            .and_then(|member| text(&member, "nick"))
            .or_else(|| text(author, "global_name"))
            .or_else(|| text(author, "username"))
      });
      let reply_content = json
         .get("content")
         .and_then(|content| content.text())
         .map(|content| excerpt(&content).chars().take(MAX_QUOTE_LENGTH).collect());
      STATE.with_borrow_mut(|state| {
         if state.account != Some(me) {
            return;
         }
         if let Some(ping) = state.pings.iter_mut().find(|ping| ping.id == ping_id) {
            ping.reply_author = reply_author;
            ping.reply_content = reply_content;
         }
         save(state);
      });
   }
}

async fn refresh(older: bool) -> Result<(), String> {
   let me = sync_account().ok_or("Sign in to Discord first")?;
   let request = STATE.with_borrow_mut(|state| {
      if state.busy || now() < state.retry_at || (older && !state.more) {
         return None;
      }
      state.busy = true;
      state.retry_at = now() + REFRESH_DELAY;
      Some((state.generation, if older { state.oldest } else { None }))
   });
   let Some((generation, before)) = request else {
      return Ok(());
   };
   let before = before.map_or_else(String::new, |id| format!("&before={id}"));
   let response = get(format!(
      "/users/@me/mentions?limit=100&roles=false&everyone=false{before}"
   ))
   .await;
   if current_user() != Some(me) || STATE.with_borrow(|state| state.generation != generation) {
      return Ok(());
   }
   STATE.with_borrow_mut(|state| {
      state.busy = false;
      match response {
         Ok(response) if response.status == 200 => {
            if let Some(json) =
               Value::parse(&response.body).filter(|json| json.kind() == Kind::Array)
            {
               let messages = json.items();
               let oldest = messages
                  .iter()
                  .filter_map(|message| id(message, "id"))
                  .min();
               if !older || oldest.is_some_and(|id| state.oldest.is_none_or(|old| id < old)) {
                  state.oldest = oldest;
                  state.more = messages.len() == 100;
               } else {
                  state.more = false;
               }
               for message in messages {
                  if let Some(ping) = ping(&message, me) {
                     if let Some(saved) = state.pings.iter_mut().find(|saved| saved.id == ping.id) {
                        if saved.reply_to.is_none() {
                           saved.reply_to = ping.reply_to;
                        }
                        if saved.reply_author.is_none() {
                           saved.reply_author = ping.reply_author;
                        }
                        if saved.reply_content.is_none() {
                           saved.reply_content = ping.reply_content;
                        }
                     } else {
                        remember(&mut state.pings, ping);
                     }
                  }
               }
               save(state);
               state.status = "Updated".to_owned();
            } else {
               state.status = "Couldn't read Discord's response.".to_owned();
            }
         },
         Ok(response) if response.status == 429 => {
            let delay = Value::parse(&response.body)
               .and_then(|json| json.get("retry_after"))
               .and_then(|value| value.number())
               .unwrap_or(60.0);
            state.retry_at = now() + (delay.clamp(1.0, 86_400.0) * 1000.0) as u64;
            state.status = "Discord asked us to wait before refreshing.".to_owned();
         },
         Ok(response) => {
            state.status = format!("Couldn't refresh (HTTP {}).", response.status);
         },
         Err(_) => {
            state.status = "Couldn't reach Discord.".to_owned();
         },
      }
   });
   load_names(me).await;
   redraw_native();
   redraw().map_err(|error| error.name().to_owned())
}

async fn show() -> Result<(), String> {
   let account = sync_account().ok_or("Sign in to Discord first")?;
   let options = Options::load();
   let server = options.server_id.trim();
   if !server.is_empty() {
      let server = server
         .parse::<u64>()
         .ok()
         .filter(|id| *id != 0)
         .ok_or("Enter a numeric Server ID in the plugin settings")?;
      if STATE.with_borrow(|state| state.inbox.is_some()) {
         close_inbox();
      }
      native::open(server, account).await?;
      return refresh(false).await;
   }
   if STATE.with_borrow(|state| state.inbox.is_some()) {
      close_inbox();
      return Ok(());
   }
   let inbox = build_inbox().map_err(|error| {
      match error {
         UiError::Failed | UiError::NotFoundInThisBuild => {
            "Open Sunbird with start-sunbird.sh from the Who Pinged Me 2.0 archive.".to_owned()
         },
         _ => format!("Couldn't open the local server ({})", error.name()),
      }
   })?;
   STATE.with_borrow_mut(|state| {
      state.channel = Channel::Replies;
      state.query.clear();
      state.show_authors = true;
      state.source_filter = Source::All;
      state.author_filter = None;
      state.oldest_first = false;
      state.inbox = Some(inbox);
      state.select_rail(true);
   });
   redraw().map_err(|error| error.name().to_owned())?;
   refresh(false).await
}

struct WhoPingedMe;

#[sunbird_sdk::plugin(
   platform: "desktop",
   grants: [gateway, discord_read, discord_write, messages],
   settings: Options,
   description: "Shows direct pings locally in native server channels\nmade by ree",
   version: "2.0.1",
   author: "ree",
)]
impl Plugin for WhoPingedMe {
   async fn init() -> Result<(), String> {
      sync_account();
      let mut subscriptions = Vec::new();
      for event in [
         Event::MessageCreate,
         Event::MessageUpdate,
         Event::MessageDelete,
         Event::MessageDeleteBulk,
      ] {
         subscriptions.push(subscribe(0, event.name(), Filter {
            channel: None,
            guild:   None,
            author:  None,
         })?);
      }
      for event in ["GUILD_CREATE", "CHANNEL_CREATE", "CHANNEL_UPDATE"] {
         subscriptions.push(subscribe(0, event, Filter {
            channel: None,
            guild:   None,
            author:  None,
         })?);
      }
      let server_button =
         Node::create(OPEN, &button("@", false)).map_err(|error| error.name().to_owned())?;
      let button =
         mount(Slot::ServerList.name(), &server_button).map_err(|error| error.name().to_owned())?;
      STATE.with_borrow_mut(|state| {
         state._subscriptions = subscriptions;
         state.rail = Some((server_button, button));
      });
      Ok(())
   }

   async fn setting_changed(key: OptionsKey, _options: Options) {
      if matches!(key, OptionsKey::ServerId) {
         STATE.with_borrow_mut(|state| {
            if let Some(inbox) = state.native.take() {
               inbox.clear();
            }
         });
      } else {
         redraw_native();
      }
   }

   async fn account_switched(_user: u64) {
      sync_account();
   }

   async fn gateway_event(_tag: u32, payload: &Payload) {
      let Some(me) = sync_account() else { return };
      let json = payload.json();
      let changed = STATE.with_borrow_mut(|state| {
         let before = state.pings.clone();
         match payload.event().as_str() {
            "GUILD_CREATE" => {
               if let (Some(guild), Some(name)) = (id(&json, "id"), text(&json, "name")) {
                  state.names.insert((true, guild), name);
               }
               if let Some(channels) = json.get("channels") {
                  for channel in channels.items() {
                     if let (Some(id), Some(name)) = (id(&channel, "id"), text(&channel, "name")) {
                        state.names.insert((false, id), name);
                     }
                  }
               }
            },
            "CHANNEL_CREATE" | "CHANNEL_UPDATE" => {
               if let (Some(id), Some(name)) = (id(&json, "id"), text(&json, "name")) {
                  state.names.insert((false, id), name);
               }
            },
            "MESSAGE_CREATE" => {
               if let Some(ping) = ping(&json, me) {
                  remember(&mut state.pings, ping);
               }
            },
            "MESSAGE_UPDATE" => {
               if let Some(ping) = state
                  .pings
                  .iter_mut()
                  .find(|ping| Some(ping.id) == payload.id())
               {
                  if let Some(content) = json.get("content").and_then(|value| value.text()) {
                     ping.content = excerpt(&content);
                  }
               }
            },
            "MESSAGE_DELETE" => state.pings.retain(|ping| Some(ping.id) != payload.id()),
            "MESSAGE_DELETE_BULK" => {
               let ids = json.get("ids").map(|ids| ids.items()).unwrap_or_default();
               state
                  .pings
                  .retain(|ping| !ids.iter().any(|id| id.unsigned() == Some(ping.id)));
            },
            _ => {},
         }
         if state.pings != before {
            save(state);
            true
         } else {
            false
         }
      });
      if changed {
         redraw_native();
         if let Err(error) = redraw() {
            write(Level::Warn, error.name());
         }
      }
   }

   async fn ui_event(tag: u32, event: UiEvent, _place: Place) {
      let result = match (tag, event) {
         (OPEN, UiEvent::Press) => show().await,
         (BACK, UiEvent::Press) | (_, UiEvent::Dismissed) => {
            close_inbox();
            Ok(())
         },
         (REFRESH, UiEvent::Press) => refresh(false).await,
         (OLDER, UiEvent::Press) => refresh(true).await,
         (REPLIES | MENTIONS, UiEvent::Press) => {
            let changed = STATE.with_borrow_mut(|state| {
               let channel = if tag == REPLIES {
                  Channel::Replies
               } else {
                  Channel::Mentions
               };
               if state.channel == channel {
                  return false;
               }
               state.channel = channel;
               state.author_filter = None;
               true
            });
            if changed {
               redraw().map_err(|error| error.name().to_owned())
            } else {
               Ok(())
            }
         },
         (AUTHORS, UiEvent::Press) => {
            STATE.with_borrow_mut(|state| state.show_authors = !state.show_authors);
            redraw().map_err(|error| error.name().to_owned())
         },
         (SOURCE | AUTHOR | SORT, UiEvent::Input(value)) => {
            STATE.with_borrow_mut(|state| {
               match tag {
                  SOURCE => {
                     state.source_filter = match value.as_str() {
                        "servers" => Source::Servers,
                        "direct" => Source::Direct,
                        _ => Source::All,
                     }
                  },
                  AUTHOR => state.author_filter = value.parse().ok(),
                  SORT => state.oldest_first = value == "oldest",
                  _ => {},
               }
            });
            redraw().map_err(|error| error.name().to_owned())
         },
         (RESET_FILTERS, UiEvent::Press) => {
            STATE
               .with_borrow_mut(|state| {
                  state.source_filter = Source::All;
                  state.author_filter = None;
                  if let Some(inbox) = &state.inbox {
                     inbox
                        .source_filter
                        .update_select(&source_options(Source::All))?;
                  }
                  Ok::<(), UiError>(())
               })
               .and_then(|()| redraw())
               .map_err(|error| error.name().to_owned())
         },
         (SEARCH, UiEvent::Input(query)) => {
            STATE.with_borrow_mut(|state| state.query = query);
            redraw().map_err(|error| error.name().to_owned())
         },
         (FIRST_LINK.., UiEvent::Press) => {
            let url = STATE.with_borrow(|state| state.links.get(&tag).cloned());
            if let Some(url) = url {
               close_inbox();
               open_url(&url).map_err(|error| error.name().to_owned())
            } else {
               Ok(())
            }
         },
         _ => Ok(()),
      };
      if let Err(error) = result {
         toast(&error);
      }
   }
}
