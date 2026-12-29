use super::*;

fn show(session: &mut Session, fixture: Value) {
    let page = Page {
        url: Url::parse("https://page.invalid/").unwrap(),
        fixture: serde_json::from_value(fixture).unwrap(),
        focus: None,
        selected: false,
        scroll: 0.,
    };
    session.navigate(page, false);
}

fn send(session: &mut Session, verb: &str, args: Value) -> Result<Value> {
    session.apply(verb, &args, &mut None)
}

#[test]
fn browser_limits_measure_encoded_images_decoded_files_and_unicode() -> Result<()> {
    assert_eq!((MAX_UPLOAD, MAX_DOWNLOAD), (25_000_000, 50_000_000));
    // Same encoded length on each side of the decoded byte limit.
    assert_eq!(checked_bytes("YWI=", 2)?, 2);
    assert!(checked_bytes("YWJj", 2).is_err());
    assert!(checked_bytes("YWJjZA==", 2).is_err());
    assert!(checked_bytes("????", 2).is_err());
    let mut session = Session::default();
    let image = format!("/9j/{}", "AAAA".repeat(1_249_999));
    show(
        &mut session,
        json!({"elements":[{"role":"textbox"}],"image":image}),
    );
    assert_eq!(
        send(&mut session, "screenshot", Value::Null)?["image"]
            .as_str()
            .unwrap()
            .len(),
        5_000_000
    );
    show(
        &mut session,
        json!({"elements":[{"role":"textbox"}],"image":format!("{image}AAAA")}),
    );
    assert!(send(&mut session, "screenshot", Value::Null).is_err());
    send(&mut session, "read", Value::Null)?;
    send(
        &mut session,
        "type",
        json!({"ref":"1","text":"🪴".repeat(50_000)}),
    )?;
    assert!(
        send(
            &mut session,
            "type",
            json!({"ref":"1","text":"🪴".repeat(50_001)})
        )
        .is_err()
    );
    Ok(())
}

#[test]
fn references_keys_names_and_click_targets() -> Result<()> {
    let mut session = Session::default();
    show(
        &mut session,
        json!({"elements":[
            {"role":"textbox"},
            {"role":"button","type":"FILE"},
            {"role":"textbox","readOnly":true},
            {"role":"button","rect":[10,10,20,10]},
            {"role":"checkbox","rect":[19,14,2,2]},
            {"role":"checkbox","rect":[5,5,0,0]}
        ]}),
    );
    send(&mut session, "read", Value::Null)?;
    for id in ["e0", "-1", "button", "1.1", "ee1", "18446744073709551616"] {
        assert!(send(&mut session, "click", json!({"ref":id})).is_err());
    }
    send(&mut session, "click", json!({"ref":" E+01 "}))?;
    let mut press = |key: &str| send(&mut session, "press", json!({"key":key}));
    for bad in ["Hyper+x", "Enterr", "Ctrl+", "", "Ctrl++x"] {
        assert!(press(bad).is_err());
    }
    let enter = press("return")?;
    assert_eq!(
        enter["key_event"],
        json!({"code":"Enter","key":"Enter","windowsVirtualKeyCode":13,"text":"\r","modifiers":0})
    );
    let meta = press("Meta+a")?;
    assert_eq!(
        meta["key_event"],
        json!({"code":"KeyA","key":"a","windowsVirtualKeyCode":65,"modifiers":4})
    );
    let combo = press("Option+Cmd+Control+Shift+Left")?;
    assert_eq!(combo["key_event"]["modifiers"], 15);
    assert_eq!(combo["key_event"]["key"], "ArrowLeft");
    assert_eq!(press("7")?["key_event"]["code"], "Digit7");
    press("Option+a")?;
    press("Shift++")?;
    press("+")?;
    press("Shift+ß")?;
    assert_eq!(press("Shift+Tab")?["key_event"]["modifiers"], 8);
    for id in [" 4 ", "e6"] {
        send(&mut session, "click", json!({"ref":id}))?;
    }
    assert!(send(&mut session, "type", json!({"ref":"3","text":"x"})).is_err());
    for (input, expected) in [
        ("..\\.draft", "draft"),
        ("C:\\docs\\Invoice 3.pdf", "Invoice 3.pdf"),
        ("../../docs/.. .note", " .note"),
        ("docs/ ...a\nb ", "ab"),
        ("docs/", "upload"),
    ] {
        let result = send(
            &mut session,
            "upload",
            json!({"ref":"E2","data":" YQ== ","name":input}),
        )?;
        assert_eq!(result["name"], expected);
    }
    assert_eq!(filename(&"🌱".repeat(121)), "🌱".repeat(120));
    let read = send(&mut session, "read", Value::Null)?;
    assert_eq!(read["elements"][0]["value"], "7a++SS");
    assert_eq!(read["elements"][4]["checked"], true);
    assert_eq!(read["elements"][5]["checked"], true);
    Ok(())
}

#[test]
fn downloads_follow_the_session() -> Result<()> {
    let mut session = Session::default();
    show(
        &mut session,
        json!({"elements":[],"downloads":[{"name":"next.crdownload","data":""}]}),
    );
    assert!(send(&mut session, "download", Value::Null).is_err());
    assert!(session.pending);
    show(
        &mut session,
        json!({"elements":[],"downloads":[
            {"name":"old","data":"YQ=="},
            {"name":"new","data":"YWI="},
            {"name":".hidden","data":"YQ=="},
            {"name":"later","pending":true,"data":""}
        ]}),
    );
    show(&mut session, json!({"elements":[]}));
    assert!(session.pending);
    assert_eq!(
        send(&mut session, "download", Value::Null)?["file"],
        json!({"name":"new","data":"YWI="})
    );
    Ok(())
}
