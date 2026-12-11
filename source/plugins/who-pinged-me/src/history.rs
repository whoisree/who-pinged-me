pub const MAX_PINGS: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, sunbird_sdk::FromJson, sunbird_sdk::ToJson)]
pub struct Ping {
   pub id:            u64,
   pub channel:       u64,
   pub guild:         Option<u64>,
   pub author:        u64,
   pub author_name:   String,
   pub avatar:        Option<String>,
   pub content:       String,
   pub timestamp:     String,
   pub reply_to:      Option<u64>,
   pub reply_author:  Option<String>,
   pub reply_content: Option<String>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Channel {
   #[default]
   Replies,
   Mentions,
}

impl Ping {
   #[must_use]
   pub const fn channel(&self) -> Channel {
      if self.reply_to.is_some() {
         Channel::Replies
      } else {
         Channel::Mentions
      }
   }
}

pub fn direct_mention(author: u64, account: u64, mentions_account: bool) -> bool {
   author != account && mentions_account
}

impl Ping {
   pub fn url(&self) -> String {
      let guild = self
         .guild
         .map_or_else(|| "@me".to_owned(), |id| id.to_string());
      format!("discord://-/channels/{guild}/{}/{}", self.channel, self.id)
   }
}

pub fn remember(pings: &mut Vec<Ping>, ping: Ping) {
   if let Some(old) = pings.iter_mut().find(|old| old.id == ping.id) {
      let mut ping = ping;
      // Some Discord endpoints omit reply metadata. Keep details we already
      // learned instead of moving a reply back into the mentions channel.
      if ping.reply_to.is_none() {
         ping.reply_to = old.reply_to;
      }
      if ping.reply_author.is_none() {
         ping.reply_author.clone_from(&old.reply_author);
      }
      if ping.reply_content.is_none() {
         ping.reply_content.clone_from(&old.reply_content);
      }
      *old = ping;
   } else {
      pings.push(ping);
   }
   pings.sort_unstable_by(|a, b| b.id.cmp(&a.id));
   pings.truncate(MAX_PINGS);
}

pub fn excerpt(text: &str) -> String {
   let mut chars = text.chars();
   let mut preview = chars.by_ref().take(500).collect::<String>();
   if chars.next().is_some() {
      preview.push('…');
   }
   preview
}

#[cfg(test)]
mod tests {
   use super::*;

   fn ping(id: u64) -> Ping {
      Ping {
         id,
         channel: 20,
         guild: Some(30),
         author: 40,
         author_name: "Alice".to_owned(),
         avatar: None,
         content: "hi".to_owned(),
         timestamp: String::new(),
         reply_to: None,
         reply_author: None,
         reply_content: None,
      }
   }

   #[test]
   fn replay_and_edits_replace_the_existing_ping() {
      let mut pings = Vec::new();
      remember(&mut pings, ping(9));
      let mut edited = ping(9);
      edited.content = "edited".to_owned();
      remember(&mut pings, edited.clone());
      assert_eq!(pings, [edited]);
   }

   #[test]
   fn late_history_does_not_evict_newer_pings() {
      let mut pings = Vec::new();
      for id in (1..=600).rev() {
         remember(&mut pings, ping(id));
      }
      assert_eq!(pings.len(), MAX_PINGS);
      assert_eq!(pings.first().unwrap().id, 600);
      assert_eq!(pings.last().unwrap().id, 101);
   }

   #[test]
   fn dm_links_use_the_dm_route() {
      let mut ping = ping(10);
      ping.guild = None;
      assert_eq!(ping.url(), "discord://-/channels/@me/20/10");
   }

   #[test]
   fn role_and_everyone_pings_do_not_count_as_direct_mentions() {
      assert!(!direct_mention(40, 12, false));
   }

   #[test]
   fn a_direct_mention_from_another_user_counts() {
      assert!(direct_mention(40, 12, true));
   }

   #[test]
   fn a_ping_from_the_account_does_not_count() {
      assert!(!direct_mention(12, 12, true));
   }

   #[test]
   fn replies_and_direct_mentions_use_separate_channels() {
      let mut reply = ping(10);
      reply.reply_to = Some(9);
      assert_eq!(reply.channel(), Channel::Replies);
      assert_eq!(ping(11).channel(), Channel::Mentions);
   }

   #[test]
   fn partial_refresh_does_not_demote_a_known_reply() {
      let mut pings = Vec::new();
      let mut reply = ping(10);
      reply.reply_to = Some(9);
      reply.reply_author = Some("Alice".to_owned());
      reply.reply_content = Some("Original message".to_owned());
      remember(&mut pings, reply);

      let mut partial = ping(10);
      partial.content = "Edited reply".to_owned();
      remember(&mut pings, partial);

      assert_eq!(pings[0].channel(), Channel::Replies);
      assert_eq!(pings[0].reply_author.as_deref(), Some("Alice"));
      assert_eq!(pings[0].reply_content.as_deref(), Some("Original message"));
      assert_eq!(pings[0].content, "Edited reply");
   }

   #[test]
   fn previews_do_not_split_unicode_characters() {
      assert_eq!(excerpt(&"é".repeat(501)), format!("{}…", "é".repeat(500)));
   }
}
