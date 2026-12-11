use phoenix_runtime::MountSlot;
use plugin_harness::{
   Api,
   Event,
   Message,
   Method,
   scenario,
};

scenario!(opens_a_local_inbox_under_home, |app| {
   app.button(MountSlot::ServerList).press();

   assert_eq!(app.page().title(), "Who Pinged Me");
   assert!(app.requests().iter().all(|request| {
      matches!(request, Api::Other {
         method: Method::Get,
         ..
      })
   }));
   assert!(app.page().buttons().contains(&"# replies (0)"));
   assert!(app.page().buttons().contains(&"# mentions (0)"));
   assert!(app.page().texts().contains(&"# replies"));
   assert!(app.page().texts().contains(&"Authors · 0"));
});

scenario!(puts_direct_mentions_in_the_mentions_channel, |app| {
   let author = app.user();
   app.button(MountSlot::ServerList).press();
   app.gateway(
      Event::MessageCreate,
      &Message::new(900)
         .by(author.id())
         .mentioning(app.me())
         .saying("You are invited"),
   );
   app.page().press(1);

   assert!(app.page().texts().contains(&"You are invited"));
   assert!(app.page().texts().contains(&"# mentions"));
   assert!(app.page().texts().contains(&"Authors · 1"));
   let page = app.page();
   let authors = page
      .buttons()
      .iter()
      .position(|label| *label == "Authors")
      .unwrap();
   page.press(authors);
   assert!(!app.page().texts().contains(&"Authors · 1"));
   app.page().press(authors);
   assert!(app.page().texts().contains(&"Authors · 1"));
   app.page().type_text(0, "unmatched");
   assert!(!app.page().texts().contains(&"You are invited"));
   app.page().type_text(0, "INVITED");
   assert!(app.page().texts().contains(&"You are invited"));
});

scenario!(puts_pinging_replies_in_the_replies_channel, |app| {
   let author = app.user();
   app.button(MountSlot::ServerList).press();
   app.gateway(
      Event::MessageCreate,
      &Message::new(900)
         .by(author.id())
         .mentioning(app.me())
         .replying_to(800)
         .saying("That reply pinged you"),
   );

   let page = app.page();
   let text = page.texts();
   assert!(text.contains(&"That reply pinged you"));
   assert!(text.contains(&"Original message 800"));
   let open = page
      .buttons()
      .iter()
      .position(|label| *label == "Original ↗")
      .unwrap();
   page.press(open);
   assert!(app.opened().last().is_some_and(|url| url.ends_with("/900")));
   app.button(MountSlot::ServerList).press();
   assert!(app.page().texts().contains(&"That reply pinged you"));
});

scenario!(sorts_newest_first_and_combines_filters, |app| {
   let alice = app.user();
   let bob = app.user();
   let guild = app.server();
   app.button(MountSlot::ServerList).press();
   app.gateway(
      Event::MessageCreate,
      &Message::new(902)
         .by(bob.id())
         .in_server(guild)
         .mentioning(app.me())
         .saying("New server ping"),
   );
   app.gateway(
      Event::MessageCreate,
      &Message::new(901)
         .by(alice.id())
         .mentioning(app.me())
         .saying("Old direct ping"),
   );
   app.page().press(1);

   let first_two = |texts: Vec<&str>| {
      texts
         .iter()
         .position(|text| *text == "New server ping")
         .unwrap()
         < texts
            .iter()
            .position(|text| *text == "Old direct ping")
            .unwrap()
   };
   assert!(first_two(app.page().texts()));
   app.page().pick(2, "oldest");
   assert!(!first_two(app.page().texts()));
   app.page().pick(0, "servers");
   assert!(app.page().texts().contains(&"New server ping"));
   assert!(!app.page().texts().contains(&"Old direct ping"));
   app.page().pick(1, &alice.id().to_string());
   assert!(app.page().texts().contains(&"No matching messages."));
   app.page().pick(0, "direct");
   assert!(app.page().texts().contains(&"Old direct ping"));
   assert!(!app.page().texts().contains(&"New server ping"));

   let page = app.page();
   let reset = page
      .buttons()
      .iter()
      .position(|label| *label == "Clear filters")
      .unwrap();
   page.press(reset);
   assert!(!first_two(app.page().texts()));
});

scenario!(groups_adjacent_pings_and_separates_dates, |app| {
   app.button(MountSlot::ServerList).press();
   for (id, time, text) in [
      (903, "2026-12-12T10:05:00Z", "Newest ping"),
      (902, "2026-12-12T10:03:00Z", "Same group"),
      (901, "2026-12-11T10:01:00Z", "Yesterday"),
   ] {
      app.gateway(
         Event::MessageCreate,
         &Message::new(id).at(time).mentioning(app.me()).saying(text),
      );
   }
   app.page().press(1);
   let page = app.page();
   let texts = page.texts();
   assert!(texts.contains(&"2026-12-12"));
   assert!(texts.contains(&"2026-12-11"));
   assert_eq!(texts.iter().filter(|text| **text == "DM · 1").count(), 2);
   assert_eq!(
      page
         .buttons()
         .iter()
         .filter(|button| **button == "Original ↗")
         .count(),
      3
   );
});

scenario!(configured_server_opens_the_native_replies_channel, |app| {
   app.setting("serverId").text("1234");
   app.reply_json(
      Api::Other {
         method: Method::Get,
         path:   "/guilds/1234/channels".to_owned(),
      },
      r#"[{"id":"911","name":"replies","type":0},{"id":"912","name":"mentions","type":0}]"#,
   );
   app.gateway(
      Event::MessageCreate,
      &Message::new(903).mentioning(app.me()).saying("A ping"),
   );
   app.button(MountSlot::ServerList).press();

   // The stand-in has no navigation command, so native navigation takes the URI
   // path.
   assert!(
      app.opened()
         .iter()
         .any(|link| link == "discord://-/channels/1234/911")
   );
   assert!(!app.page_open());
   assert!(app.toasts().is_empty(), "{:?}", app.toasts());
   assert!(app.requests().iter().all(|request| {
      matches!(request, Api::Other {
         method: Method::Get,
         ..
      })
   }));
});

scenario!(
   reports_missing_native_channels_without_creating_them,
   |app| {
      app.setting("serverId").text("1234");
      app.reply_json(
         Api::Other {
            method: Method::Get,
            path:   "/guilds/1234/channels".to_owned(),
         },
         r#"[{"id":"911","name":"replies","type":0}]"#,
      );
      app.button(MountSlot::ServerList).press();
      assert!(!app.page_open());
      assert!(app.opened().is_empty());
      assert!(app.toasts().iter().any(|toast| toast.contains("#mentions")));
      assert_eq!(app.requests().len(), 1);
   }
);
