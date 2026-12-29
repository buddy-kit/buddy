// Test-only, explicitly isolated local visual preview. Never sends to production peers.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "requires BUDDY_LOCAL_PREVIEW_ROOT and explicit marker in an isolated demo"]
async fn prepare_demo_game_chat() -> Result<()> {
    #[derive(Deserialize)]
    struct Cell {
        label: String,
        value: String,
        tooltip: String,
        icon_png: Option<Vec<u8>>,
    }
    #[derive(Deserialize)]
    struct Draft {
        title: String,
        stats: Vec<(String, String)>,
        cells: Vec<Cell>,
        series: Vec<chat::ShareSeries>,
        accent: Option<[u8; 3]>,
        format: String,
        path: PathBuf,
    }
    let root = PathBuf::from(
        std::env::var_os("BUDDY_LOCAL_PREVIEW_ROOT").context("Preview root required")?,
    )
    .canonicalize()?;
    ensure!(
        root.join(".buddy-local-preview-only").is_file(),
        "Preview marker required"
    );
    let profile = root.join("profile").canonicalize()?;
    ensure!(
        profile.starts_with(&root) && profile != root,
        "Isolated profile required"
    );
    let receiver = Store::at(profile.join("social"));
    let _exclusive = receiver
        .owner_lock()
        .context("Close the isolated demo first")?;
    // Replace only the explicitly synthetic contact from the first UI preview,
    // while preserving its on-disk history and all other profile records.
    for name in ["fixture-peer", "fixture-peer-v2"] {
        let previous = root.join(name).join("social");
        if previous.is_dir() {
            let old = Store::at(previous).id()?;
            if receiver.friends()?.contains_key(&old) {
                receiver.forget(&old)?;
            }
        }
    }
    let sender = Store::at(root.join("fixture-peer-v3").join("social"));
    sender.rename("Demo friend (local test)")?;
    let (a, b) = (sender.id()?, receiver.id()?);
    sender.test_confirm_friend(&receiver)?;
    receiver.test_confirm_friend(&sender)?;
    let routes = MemoryLookup::new();
    let (at, ar) = crate::loopback::open(crate::identity(&sender.0)?, routes.clone()).await?;
    let (bt, br) = crate::loopback::open(crate::identity(&receiver.0)?, routes).await?;
    let (ac, aj) = start_local(sender.clone(), at, ar)?;
    let (bc, bj) = start_local(receiver.clone(), bt, br)?;
    wait(|| bc.snapshot().friends.contains_key(&a) && ac.snapshot().friends.contains_key(&b))
        .await?;
    ac.send_chat(b.clone(),chat::Payload::Text("Local test only: two synthetic game recordings. Drag the charts or View to open a read-only replay.".into()))?;
    for (plugin, name) in [
        ("dota2", "dota/synthetic-sniper-demo.draft.json"),
        ("ravenswatch", "raven/scarlet-synthetic-draft.json"),
    ] {
        let path = root.join("fixtures").join(name);
        let draft: Draft = serde_json::from_slice(&fs::read(&path)?)?;
        let already_cached = bc.chat_history(&a)?.into_iter().any(|m| match m.payload {
            chat::Payload::Share(card) if card.plugin_id == plugin && card.title == draft.title => {
                receiver
                    .chat()
                    .cached_share(&a, &card, true)
                    .is_ok_and(|v| v.is_some())
            }
            _ => false,
        });
        if already_cached {
            continue;
        }
        let cells = draft
            .cells
            .into_iter()
            .map(|c| chat::ShareCell {
                label: c.label,
                value: c.value,
                tooltip: (!c.tooltip.is_empty()).then_some(c.tooltip),
                icon_key: None,
                icon_png_hex: c
                    .icon_png
                    .map(|bytes| bytes.iter().map(|v| format!("{v:02x}")).collect()),
            })
            .collect();
        let card = sender.chat().stage_share(
            path.parent().context("fixture path")?,
            &draft.path,
            plugin.into(),
            draft.format,
            draft.title,
            draft.stats,
            cells,
            draft.accent,
            draft.series,
        )?;
        ac.send_chat(b.clone(), chat::Payload::Share(card.clone()))?;
        wait(|| {
            bc.chat_history(&a).is_ok_and(|v| {
                v.iter()
                    .any(|m| m.payload == chat::Payload::Share(card.clone()))
            })
        })
        .await?;
        assert!(receiver.chat().cached_share(&a, &card, true)?.is_none());
        bc.download_share(a.clone(), card.clone())?;
        let (got, path) = downloaded(&bc).await?;
        assert_eq!(got, card);
        assert_eq!(fs::read(&path)?, fs::read(&draft.path)?);
        println!("Cached validated {} preview at {}", plugin, path.display());
    }
    let received = bc
        .chat_history(&a)?
        .into_iter()
        .find(|m| matches!(&m.payload,chat::Payload::Share(card) if card.plugin_id=="ravenswatch"))
        .context("Raven preview required")?;
    let reply = chat::Payload::Reply {
        to: received.id.clone(),
        text: "Demo reply: Nice run! 👍".into(),
    };
    bc.send_chat(a.clone(), reply.clone())?;
    wait(|| {
        ac.chat_history(&b)
            .is_ok_and(|v| v.iter().any(|m| m.payload == reply))
    })
    .await?;
    let received_reply = ac
        .chat_history(&b)?
        .into_iter()
        .find(|m| m.payload == reply)
        .context("Reply did not arrive")?;
    let answer = chat::Payload::Reply {
        to: received_reply.id,
        text: "Demo answer: thanks! ☺".into(),
    };
    ac.send_chat(b.clone(), answer.clone())?;
    wait(|| {
        bc.chat_history(&a)
            .is_ok_and(|v| v.iter().any(|m| m.payload == answer))
    })
    .await?;
    drop(ac);
    drop(bc);
    aj.await??;
    bj.await??;
    println!("Local test friend ready: {}", sender.name());
    Ok(())
}
