//! Projects the inbox into existing text channels using Sunbird's local message
//! API.

use crate::{
   Channel,
   Options,
   Ping,
   STATE,
   Source,
   State,
   id,
   ping_location,
   sunbird::plugin::{
      discord::get,
      discord_write::command,
      json::{
         Kind,
         Value,
      },
      messages::{
         add_local,
         delete_local,
      },
      ui::open_url,
   },
   text,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Channels {
   server:   u64,
   replies:  u64,
   mentions: u64,
}

#[derive(PartialEq, Eq)]
struct Entry {
   author:      u64,
   author_name: String,
   avatar:      Option<String>,
   body:        String,
}

impl Entry {
   fn from_ping(ping: &Ping, location: &str) -> Self {
      let mut lines = vec![format!("Source · {location}")];
      if ping.reply_to.is_some() {
         let author = ping.reply_author.as_deref().unwrap_or("a message");
         lines.push(format!("Replying to {author}"));
         if let Some(quote) = &ping.reply_content {
            lines.extend(quote.lines().map(|line| format!("> {line}")));
         }
      }
      lines.push(if ping.content.is_empty() {
         "Message has no text".to_owned()
      } else {
         ping.content.clone()
      });
      let link = ping.url().replace("discord://-", "https://discord.com");
      lines.push(format!("[Open original]({link})"));
      let avatar = ping
         .avatar
         .as_deref()
         .filter(|url| url.contains("/avatars/"))
         .and_then(|url| url.rsplit('/').next())
         .and_then(|file| file.split('.').next())
         .map(str::to_owned);
      Self {
         author: ping.author,
         author_name: ping.author_name.clone(),
         avatar,
         body: lines.join("\n"),
      }
   }
}

struct Projection {
   id:    String,
   entry: Entry,
}

pub struct Inbox {
   channels: Channels,
   replies:  Vec<Projection>,
   mentions: Vec<Projection>,
}

impl Inbox {
   pub fn clear(self) {
      clear(self.channels.replies, self.replies);
      clear(self.channels.mentions, self.mentions);
   }

   pub fn redraw(state: &mut State, options: &Options) -> Result<(), String> {
      let Some(inbox) = state.native.as_ref() else {
         return Ok(());
      };
      let channels = inbox.channels;
      let source = match options.native_source.trim().to_ascii_lowercase().as_str() {
         "servers" => Source::Servers,
         "dm" => Source::Direct,
         _ => Source::All,
      };
      let author = options.native_author_id.trim().parse::<u64>().ok();
      let mut replies = Vec::new();
      let mut mentions = Vec::new();
      for ping in state.pings.iter().filter(|ping| {
         ![channels.replies, channels.mentions].contains(&ping.channel)
            && source.matches(ping)
            && author.is_none_or(|author| author == ping.author)
      }) {
         let entries = match ping.channel() {
            Channel::Replies => &mut replies,
            Channel::Mentions => &mut mentions,
         };
         entries.push(Entry::from_ping(ping, &ping_location(&state.names, ping)));
      }
      if !options.native_newest_first {
         replies.reverse();
         mentions.reverse();
      }
      let inbox = state.native.as_mut().ok_or("Inbox closed")?;
      let replies_ok = reconcile(
         channels.server,
         channels.replies,
         &mut inbox.replies,
         replies,
      );
      let mentions_ok = reconcile(
         channels.server,
         channels.mentions,
         &mut inbox.mentions,
         mentions,
      );
      if replies_ok && mentions_ok {
         Ok(())
      } else {
         Err("Sunbird couldn't add local messages in this build.".to_owned())
      }
   }
}

fn clear(channel: u64, messages: Vec<Projection>) {
   let channel = channel.to_string();
   for message in messages {
      delete_local(&channel, &message.id);
   }
}

fn reconcile(server: u64, channel: u64, shown: &mut Vec<Projection>, entries: Vec<Entry>) -> bool {
   let prefix = shown
      .iter()
      .zip(&entries)
      .take_while(|(shown, next)| shown.entry == **next)
      .count();
   clear(channel, shown.split_off(prefix));
   let channel = channel.to_string();
   let server = server.to_string();
   for entry in entries.into_iter().skip(prefix) {
      let author = entry.author.to_string();
      let Some(id) = add_local(
         &channel,
         &entry.body,
         &entry.author_name,
         Some(&author),
         entry.avatar.as_deref(),
         Some(&server),
         false,
         "[]",
      ) else {
         return false;
      };
      shown.push(Projection { id, entry });
   }
   true
}

async fn channels(server: u64) -> Result<Channels, String> {
   let response = get(format!("/guilds/{server}/channels"))
      .await
      .map_err(|_| "Couldn't read channels for this Server ID".to_owned())?;
   if response.status != 200 {
      return Err(format!(
         "Couldn't read this server's channels (HTTP {})",
         response.status
      ));
   }
   let list = Value::parse(&response.body)
      .filter(|list| list.kind() == Kind::Array)
      .ok_or("Discord returned an unreadable channel list")?;
   let items = list.items();
   let find = |name: &str| {
      let mut matches = items.iter().filter_map(|channel| {
         if id(channel, "type") == Some(0)
            && text(channel, "name").is_some_and(|actual| actual == name)
         {
            id(channel, "id")
         } else {
            None
         }
      });
      let channel = matches
         .next()
         .ok_or_else(|| format!("Create a text channel named #{name} on the configured server"))?;
      if matches.next().is_some() {
         return Err(format!(
            "More than one text channel is named #{name} on the configured server"
         ));
      }
      Ok(channel)
   };
   Ok(Channels {
      server,
      replies: find("replies")?,
      mentions: find("mentions")?,
   })
}

pub async fn open(server: u64, account: u64) -> Result<(), String> {
   let channels = channels(server).await?;
   let options = Options::load();
   if super::current_user() != Some(account)
      || options.server_id.trim().parse::<u64>() != Ok(server)
   {
      return Ok(());
   }
   STATE.with_borrow_mut(|state| {
      // Reopening also restores rows that the client evicted from its channel
      // cache.
      if let Some(previous) = state.native.take() {
         previous.clear();
      }
      state.native = Some(Inbox {
         channels,
         replies: Vec::new(),
         mentions: Vec::new(),
      });
      Inbox::redraw(state, &options)
   })?;
   let args = format!(
      r#"{{"guild_id":"{}","channel_id":"{}"}}"#,
      server, channels.replies
   );
   if command("select_channel".to_owned(), args).await.is_err()
      && super::current_user() == Some(account)
      && Options::load().server_id.trim().parse::<u64>() == Ok(server)
   {
      open_url(&format!(
         "discord://-/channels/{server}/{}",
         channels.replies
      ))
      .map_err(|error| error.name().to_owned())?;
   }
   Ok(())
}
