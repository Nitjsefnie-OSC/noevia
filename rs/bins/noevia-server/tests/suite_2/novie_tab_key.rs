//! "Add this device" (novie_tab/key.rs) against the made-up door: two browsers of his, one that opens her and one that
//! doesn't yet. The passkeys are made up here and signed for real.
use super::*;

/// A second browser of his: signed in, not unlocked.
fn new_device(at: SocketAddr) -> Him {
    Him {
        at,
        cookie: ADMIN.replace("cowork_session=", "cowork_session=second-session; was="),
    }
}

/// A passkey for what `/key` `make` gave, as a browser would make it. `more` says how it is made falsely.
fn passkey(door: &Door, begun: &Value, more: Value) -> Value {
    let mut ask = json!({"test": "make", "options": begun["options"]});
    ask.as_object_mut()
        .unwrap()
        .extend(more.as_object().unwrap().clone());
    door.test(ask)
}

/// The new device's side up to the number: what the page gets, and the passkey.
pub(super) async fn ask(from: &Him, door: &Door, name: &str) -> (Value, Value) {
    let begun = from.post("/key", json!({"step": "make"})).await;
    assert_eq!(begun.status, 200, "{}", begun.text);
    let begun = begun.json();
    let made = passkey(door, &begun, json!({}));
    let ask = json!({"step": "ask", "token": begun["token"], "credential": made["credential"], "name": name});
    let said = from.post("/key", ask).await;
    assert_eq!(said.status, 200, "{}", said.text);
    (said.json(), made)
}

/// The known device's side: the number typed, and the touch.
pub(super) async fn confirm(him: &Him, door: &Door, asked: &Value) -> Said {
    let begin = json!({"step": "begin", "ask": asked["ask"], "number": asked["number"]});
    let begun = him.post("/key", begin).await;
    assert_eq!(begun.status, 200, "{}", begun.text);
    let begun = begun.json();
    let answer = json!({"step": "answer", "ask": asked["ask"], "challenge_id": begun["challenge_id"], "credential": door.touch(&begun)});
    him.post("/key", answer).await
}

async fn wait(from: &Him, asked: &Value) -> Value {
    let said = from
        .post("/key", json!({"step": "wait", "ask": asked["ask"]}))
        .await;
    said.json()["state"].clone()
}

async fn unlock_with(from: &Him, door: &Door, made: &Value) -> Said {
    let asked = from.post("/unlock", json!({"step": "begin"})).await.json();
    let touch = door.test(
        json!({"test": "touch", "options": asked["options"], "with": made["credential"]["id"]}),
    );
    let answer =
        json!({"step": "answer", "challenge_id": asked["challenge_id"], "credential": touch});
    from.post("/unlock", answer).await
}

fn added(door: &Door) -> usize {
    let steps = door.heard();
    steps
        .iter()
        .filter(|h| h["do"] == "add_key" && h["step"] == "ask")
        .count()
}

#[tokio::test]
async fn a_new_device_is_added_by_one_that_opens_her_and_then_opens_her_itself() {
    let (data, door, him) = tab().await;
    let mut new = new_device(him.at);
    let keys = him.get("/status").await.json()["keys"].clone();
    let hand = json!({"ask": null, "name": null, "at": null, "noted": true});
    assert_eq!(keys, json!({"most": 8, "asking": null, "list": [hand]}));
    assert_eq!(new.get("/status").await.json(), json!({"unlocked": false}));
    assert_eq!(
        new.post("/key", json!({"step": "can"})).await.json(),
        json!({"can": true})
    );

    let (asked, made) = ask(&new, &door, "Windows PC").await;
    let number = asked["number"].as_str().unwrap();
    assert!(number.len() == 6 && number.bytes().all(|b| b.is_ascii_digit()));
    // The door got the key that this server read out of the registration, and its id.
    let heard = door.heard().pop().unwrap();
    assert_eq!(
        heard["key"],
        json!({"id": made["credential"]["id"], "public": made["cose"]})
    );
    // Not added yet: it opens nothing.
    assert_eq!(wait(&new, &asked).await, "waiting");
    assert_eq!(unlock_with(&new, &door, &made).await.status, 403);

    // The one that opens her sees the request, and never the number.
    let status = him.get("/status").await;
    assert_eq!(status.json()["keys"]["asking"]["ask"], asked["ask"]);
    assert_eq!(status.json()["keys"]["asking"]["name"], "Windows PC");
    assert!(!status.text.contains(number), "{}", status.text);
    let said = confirm(&him, &door, &asked).await;
    assert_eq!(said.status, 200, "{}", said.text);
    assert_eq!(
        (&said.json()["name"], &said.json()["count"]),
        (&json!("Windows PC"), &json!(2))
    );
    assert_eq!(wait(&new, &asked).await, "added");

    let opened = unlock_with(&new, &door, &made).await;
    assert_eq!(opened.status, 200, "{}", opened.text);
    let first = opened.cookies()[0].split(';').next().unwrap().to_owned();
    new.cookie = format!("{}; {first}", new.cookie);
    // Told on every device of his until he has read it.
    for device in [&him, &new] {
        let list = device.get("/status").await.json()["keys"]["list"].clone();
        assert_eq!(list[0]["ask"], asked["ask"]);
        assert_eq!((&list[0]["noted"], &list[1]), (&json!(false), &hand));
    }
    let noted = json!({"step": "noted", "ask": asked["ask"]});
    assert_eq!(new.post("/key", noted).await.json(), json!({"noted": true}));
    let list = him.get("/status").await.json()["keys"]["list"].clone();
    assert_eq!(list[0]["noted"], true);

    // It is no key of Noevia's: nothing of it is stored, and a sign-in with it is none.
    let db = Connection::open(data.path().join("cowork.db")).unwrap();
    let count = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(count("SELECT count(*) FROM passkeys"), 0);
    assert_eq!(
        count("SELECT count(*) FROM challenges WHERE kind LIKE 'novie-key%'"),
        0
    );
}

#[tokio::test]
async fn a_new_passkey_never_takes_the_place_of_another() {
    let (data, _door, him) = tab().await;
    let mut ids = BTreeSet::new();
    for _ in 0..3 {
        let options = him.post("/key", json!({"step": "make"})).await.json()["options"].clone();
        assert_eq!(options["rp"]["id"], SITE);
        assert_eq!(
            options["authenticatorSelection"]["userVerification"],
            "required"
        );
        assert_eq!(options["user"]["name"], "Novie");
        ids.insert(options["user"]["id"].as_str().unwrap().to_owned());
    }
    let db = Connection::open(data.path().join("cowork.db")).unwrap();
    let own: String = db
        .query_row("SELECT webauthn_user_id FROM users WHERE id=?1", [A], |r| {
            r.get(0)
        })
        .unwrap();
    ids.insert(own);
    assert_eq!(ids.len(), 4, "each has a user.id of its own");
}

/// The page never hands a key through by itself: what this server hasn't checked never reaches her door.
#[tokio::test]
async fn only_a_passkey_made_here_and_now_reaches_the_door() {
    let (_data, door, him) = tab().await;
    let new = new_device(him.at);
    let begin = |who: Him| async move { who.post("/key", json!({"step": "make"})).await.json() };
    let send = |token: Value, credential: Value| {
        let body = json!({"step": "ask", "token": token, "credential": credential, "name": "PC"});
        let new = new_device(him.at);
        async move { new.post("/key", body).await }
    };
    for (what, falsely) in [
        (
            "another site's page",
            json!({"origin": "https://elsewhere.example"}),
        ),
        (
            "another site's passkey",
            json!({"rpId": "elsewhere.example"}),
        ),
        ("nobody was checked", json!({"flags": 0x41})),
        ("nobody was there", json!({"flags": 0x44})),
        (
            "a sign-in, not a new passkey",
            json!({"type": "webauthn.get"}),
        ),
    ] {
        let begun = begin(new_device(him.at)).await;
        let made = passkey(&door, &begun, falsely);
        let said = send(begun["token"].clone(), made["credential"].clone()).await;
        assert_eq!(code(&said), (403, "touch_refused".into()), "{what}");
    }
    // Another challenge than the one that was given.
    let (one, two) = (
        begin(new_device(him.at)).await,
        begin(new_device(him.at)).await,
    );
    let made = passkey(&door, &one, json!({}));
    let said = send(two["token"].clone(), made["credential"].clone()).await;
    assert_eq!(code(&said), (403, "touch_refused".into()));
    // Made in another browser of his, a sign-in's challenge, or one nobody gave.
    let others = begin(Him::new(him.at)).await;
    let made = passkey(&door, &others, json!({}));
    let said = send(others["token"].clone(), made["credential"].clone()).await;
    assert_eq!(code(&said), (409, "challenge_over".into()));
    let register = call(
        him.at,
        "POST",
        "/api/auth/passkeys/register/options",
        &new.headers(),
        "{}",
    )
    .await;
    if register.status == 200 {
        let begun = register.json();
        let made = passkey(&door, &begun, json!({}));
        let said = send(begun["challengeToken"].clone(), made["credential"].clone()).await;
        assert_eq!(code(&said), (409, "challenge_over".into()));
    }
    let said = send(json!("made-up"), made["credential"].clone()).await;
    assert_eq!(code(&said), (409, "challenge_over".into()));
    // A page that names the public key itself.
    let begun = begin(new_device(him.at)).await;
    let made = passkey(&door, &begun, json!({}));
    let mut named = made["credential"].clone();
    named["response"]["publicKey"] = made["cose"].clone();
    let said = send(begun["token"].clone(), named).await;
    assert_eq!(code(&said), (400, "bad_request".into()));
    assert_eq!(added(&door), 0, "the door was asked");

    // The good one goes through once.
    let said = send(begun["token"].clone(), made["credential"].clone()).await;
    assert_eq!(said.status, 200, "{}", said.text);
    let again = send(begun["token"].clone(), made["credential"].clone()).await;
    assert_eq!(code(&again), (409, "challenge_over".into()));
    assert_eq!(added(&door), 1);
}

/// He types the number. Without it, with a wrong one or after three of them there is nothing to touch for.
#[tokio::test]
async fn three_wrong_numbers_end_it() {
    let (_data, door, mut him) = tab().await;
    let new = new_device(him.at);
    let (asked, _made) = ask(&new, &door, "PC").await;
    let right = asked["number"].as_str().unwrap().to_owned();
    let wrong = if right == "000000" {
        "000001"
    } else {
        "000000"
    };
    let begin = |number: Value| json!({"step": "begin", "ask": asked["ask"], "number": number});
    let without = him
        .post("/key", json!({"step": "begin", "ask": asked["ask"]}))
        .await;
    assert_eq!(code(&without), (400, "bad_request".into()));
    for left in [2, 1] {
        let said = him.post("/key", begin(json!(wrong))).await;
        assert_eq!(code(&said), (409, "wrong_number".into()));
        assert_eq!(said.json()["left"], left);
        assert!(!said.text.contains(&right) && !said.text.contains("options"));
    }
    let said = him.post("/key", begin(json!(wrong))).await;
    assert_eq!(code(&said), (429, "too_many".into()));
    assert!(said.json()["retry_after"].as_u64().unwrap() > 800);
    // The right one comes too late, the new device hears that it is over, and no other gets in meanwhile.
    assert_eq!(
        code(&him.post("/key", begin(json!(right))).await),
        (429, "too_many".into())
    );
    assert_eq!(wait(&new, &asked).await, "over");
    let begun = new.post("/key", json!({"step": "make"})).await.json();
    let made = passkey(&door, &begun, json!({}));
    let ask = json!({"step": "ask", "token": begun["token"], "credential": made["credential"]});
    assert_eq!(code(&new.post("/key", ask).await), (429, "too_many".into()));
    // Unlocking goes on as usual.
    him.unlock(&door).await;
    assert_eq!(
        him.get("/status").await.json()["keys"]["list"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn saying_yes_or_no_needs_a_device_that_opens_her() {
    let (_data, door, him) = tab().await;
    let new = new_device(him.at);
    let (asked, _made) = ask(&new, &door, "PC").await;
    let begin = json!({"step": "begin", "ask": asked["ask"], "number": asked["number"]});
    let begun = him.post("/key", begin.clone()).await.json();
    let answer = json!({"step": "answer", "ask": asked["ask"], "challenge_id": begun["challenge_id"], "credential": door.touch(&begun)});
    let before = door.heard().len();
    for body in [
        begin,
        answer.clone(),
        json!({"step": "refuse", "ask": asked["ask"]}),
        json!({"step": "noted", "ask": asked["ask"]}),
    ] {
        let said = new.post("/key", body.clone()).await;
        assert_eq!(code(&said), (423, "locked".into()), "{body}");
    }
    assert_eq!(door.heard().len(), before, "the door was asked");

    // His no ends it, also for a touch that was already on its way.
    let no = json!({"step": "refuse", "ask": asked["ask"]});
    assert_eq!(
        him.post("/key", no.clone()).await.json(),
        json!({"refused": true})
    );
    assert_eq!(
        code(&him.post("/key", answer).await),
        (409, "not_found".into())
    );
    assert_eq!(code(&him.post("/key", no).await), (409, "not_found".into()));
    assert_eq!(wait(&new, &asked).await, "over");

    // The new device can take its own request back; a second one waits meanwhile.
    let (asked, _made) = ask(&new, &door, "PC").await;
    let begun = him.post("/key", json!({"step": "make"})).await.json();
    let made = passkey(&door, &begun, json!({}));
    let second = json!({"step": "ask", "token": begun["token"], "credential": made["credential"]});
    let said = him.post("/key", second).await;
    assert_eq!(code(&said), (409, "busy".into()));
    assert!(said.json()["retry_after"].as_u64().unwrap() > 200);
    let dropped = new
        .post("/key", json!({"step": "drop", "ask": asked["ask"]}))
        .await;
    assert_eq!(dropped.json(), json!({"state": "over"}));
}

/// The touch says "add this device" and nothing else, and is good for one request, once.
#[tokio::test]
async fn a_touch_adds_the_one_key_it_was_given_for() {
    let (_data, door, him) = tab().await;
    let new = new_device(him.at);
    let (first, _) = ask(&new, &door, "first").await;
    let begin =
        |asked: &Value| json!({"step": "begin", "ask": asked["ask"], "number": asked["number"]});
    let begun = him.post("/key", begin(&first)).await.json();
    // What the browser is asked to sign carries this purpose, not the door's own bytes nor another purpose.
    let mut unlock = him.post("/unlock", json!({"step": "begin"})).await.json();
    let answer = |asked: &Value, begun: &Value, touch: Value| json!({"step": "answer", "ask": asked["ask"], "challenge_id": begun["challenge_id"], "credential": touch});
    let said = him
        .post("/key", answer(&first, &begun, door.touch(&unlock)))
        .await;
    assert_eq!(code(&said), (403, "touch_refused".into()));
    // A touch for "add" opens nothing.
    let begun = him.post("/key", begin(&first)).await.json();
    unlock["credential"] = door.touch(&begun);
    let cross = json!({"step": "answer", "challenge_id": begun["challenge_id"], "credential": unlock["credential"]});
    assert_eq!(
        code(&him.post("/unlock", cross).await),
        (403, "touch_refused".into())
    );

    // The touch he gave for one device is not good for the next one that asks.
    let begun = him.post("/key", begin(&first)).await.json();
    let touch = door.touch(&begun);
    him.post("/key", json!({"step": "refuse", "ask": first["ask"]}))
        .await;
    let (second, _) = ask(&new, &door, "second").await;
    let said = him.post("/key", answer(&second, &begun, touch)).await;
    assert_eq!(code(&said), (403, "touch_refused".into()));

    let begun = him.post("/key", begin(&second)).await.json();
    let good = answer(&second, &begun, door.touch(&begun));
    assert_eq!(him.post("/key", good.clone()).await.status, 200);
    assert_eq!(
        code(&him.post("/key", good).await),
        (409, "not_found".into())
    );
    let list = him.get("/status").await.json()["keys"]["list"].clone();
    assert_eq!(
        (list.as_array().unwrap().len(), &list[0]["name"]),
        (2, &json!("second"))
    );
}

/// A door that answers for another request has not said that this one is done.
#[tokio::test]
async fn an_answer_for_another_request_is_none() {
    let (_data, door, him) = tab().await;
    let (asked, _) = ask(&him, &door, "PC").await;
    let begin = json!({"step": "begin", "ask": asked["ask"], "number": asked["number"]});
    let begun = him.post("/key", begin).await.json();
    let answer = json!({"step": "answer", "ask": asked["ask"], "challenge_id": begun["challenge_id"], "credential": door.touch(&begun)});
    door.set(json!({"falsely": {"key": {"ask": "k_another"}}}));
    for body in [
        json!({"step": "wait", "ask": asked["ask"]}),
        answer,
        json!({"step": "noted", "ask": asked["ask"]}),
        json!({"step": "drop", "ask": asked["ask"]}),
    ] {
        let said = him.post("/key", body.clone()).await;
        assert_eq!(code(&said), (503, "door_failed".into()), "{body}");
    }
    door.set(json!({"falsely": null}));
    let (asked, _) = ask(&him, &door, "PC").await;
    door.set(json!({"falsely": {"key": {"ask": "k_another"}}}));
    let no = json!({"step": "refuse", "ask": asked["ask"]});
    assert_eq!(
        code(&him.post("/key", no).await),
        (503, "door_failed".into())
    );
}

#[tokio::test]
async fn an_older_door_offers_nothing_of_it() {
    let (_data, door, him) = tab().await;
    door.set(json!({"older": "keys"}));
    let status = him.get("/status").await.json();
    assert!(
        status["unlocked"] == true && status.get("keys").is_none(),
        "{status}"
    );
    assert_eq!(
        him.post("/key", json!({"step": "can"})).await.json(),
        json!({"can": false})
    );
    // A door that isn't there has said nothing about it.
    door.set(json!({"fail": "away", "older": null}));
    assert_eq!(
        code(&him.post("/key", json!({"step": "can"})).await),
        (503, "away".into())
    );
}
