use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::{
    io::{BufRead, BufReader, Write},
    process::{Child, Stdio},
    time::Duration,
};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use uuid::Uuid;

type Client = WebSocketStream<MaybeTlsStream<tokio::net::TcpStream>>;

async fn send(client: &mut Client, value: &Value) {
    let bytes = rmp_serde::to_vec_named(value).unwrap();
    client.send(Message::Binary(bytes.into())).await.unwrap();
}

async fn next(client: &mut Client) -> Value {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            match client.next().await.unwrap().unwrap() {
                Message::Binary(frame) => return rmp_serde::from_slice(&frame).unwrap(),
                Message::Ping(_) => client.flush().await.unwrap(),
                other => panic!("unexpected frame {other:?}"),
            }
        }
    })
    .await
    .expect("event timed out")
}

async fn connect(url: &str, name: &str, register: bool) -> (Client, Value) {
    let (mut client, _) = connect_async(url).await.unwrap();
    send(
        &mut client,
        &json!({"type": if register {"register"} else {"login"},
        "username":name,"password":"Integration-test-123"}),
    )
    .await;
    let ready = next(&mut client).await;
    assert_eq!(ready["type"], "ready", "{ready}");
    (client, ready)
}

struct TestServer(Child);
impl Drop for TestServer {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

async fn test_server() -> (TestServer, String, sqlx::MySqlPool) {
    let database =
        std::env::var("PRIVATECHAT_TEST_DATABASE_URL").expect("Set PRIVATECHAT_TEST_DATABASE_URL");
    let mut server = TestServer(
        std::process::Command::new(env!("CARGO_BIN_EXE_privatechat-server"))
            .env("PRIVATECHAT_DATABASE_URL", &database)
            .env("PRIVATECHAT_BIND", "127.0.0.1:0")
            .stdout(Stdio::piped())
            .spawn()
            .unwrap(),
    );
    let mut line = String::new();
    BufReader::new(server.0.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let address = line
        .trim()
        .strip_prefix("PrivateChat listening on ")
        .expect("server did not start");
    let url = format!("ws://{address}/v1/chat");
    let pool = sqlx::MySqlPool::connect(&database).await.unwrap();
    let has_owner =
        || sqlx::query_scalar::<_, bool>("SELECT EXISTS(SELECT 1 FROM pc_owner)").fetch_one(&pool);
    if !has_owner().await.unwrap() {
        let mut init = std::process::Command::new(env!("CARGO_BIN_EXE_privatechat-server"))
            .args(["--init-owner", "integration_owner"])
            .env("PRIVATECHAT_DATABASE_URL", &database)
            .stdin(Stdio::piped())
            .spawn()
            .unwrap();
        writeln!(init.stdin.take().unwrap(), "{}", Uuid::new_v4()).unwrap();
        // Other integration tests can finish initializing this disposable database first.
        let status = init.wait().unwrap();
        assert!(status.success() || has_owner().await.unwrap());
    }
    (server, url, pool)
}

#[tokio::test]
#[ignore = "requires PRIVATECHAT_TEST_DATABASE_URL pointing to a disposable MariaDB database"]
async fn delegated_roles_respect_channel_access_and_revocation() {
    use privatechat_protocol::perms;
    let (_server, url, pool) = test_server().await;
    let suffix = &Uuid::new_v4().simple().to_string()[..12];
    let manager = format!("manager_{suffix}");
    let target = format!("member_{suffix}");
    let (first, _) = connect(&url, &manager, true).await;
    drop(first);
    let (member, _) = connect(&url, &target, true).await;
    drop(member);
    let mut roles = Vec::new();
    for (name, priority, mask) in [
        ("manage", 60, perms::MANAGE_ROLES),
        ("limited", 5, perms::MODERATE_MEMBERS),
    ] {
        let id = sqlx::query("INSERT INTO pc_roles(name,priority,permissions) VALUES(?,?,?)")
            .bind(format!("{name}_{suffix}"))
            .bind(priority)
            .bind(mask)
            .execute(&pool)
            .await
            .unwrap()
            .last_insert_id();
        roles.push(id);
    }
    sqlx::query("INSERT INTO pc_account_roles SELECT id,? FROM pc_accounts WHERE username=?")
        .bind(roles[0])
        .bind(&manager)
        .execute(&pool)
        .await
        .unwrap();
    // Simulate the persisted rank left by earlier versions.
    sqlx::query("UPDATE pc_accounts SET moderation_rank=2 WHERE username=?")
        .bind(&manager)
        .execute(&pool)
        .await
        .unwrap();
    let room = sqlx::query("INSERT INTO pc_rooms(name,public) VALUES(?,TRUE)")
        .bind(format!("restricted_{suffix}"))
        .execute(&pool)
        .await
        .unwrap()
        .last_insert_id();
    sqlx::query(
        "INSERT INTO pc_members(account_id,room_id) SELECT id,? FROM pc_accounts WHERE username=?",
    )
    .bind(room)
    .bind(&manager)
    .execute(&pool)
    .await
    .unwrap();
    let default_id: u32 = sqlx::query_scalar("SELECT id FROM pc_roles WHERE is_default")
        .fetch_one(&pool)
        .await
        .unwrap();
    sqlx::query("INSERT INTO pc_room_role_overrides VALUES(?,?,0,?)")
        .bind(room)
        .bind(default_id)
        .bind(perms::VIEW_CHANNEL)
        .execute(&pool)
        .await
        .unwrap();
    let (mut actor, ready) = connect(&url, &manager, false).await;
    assert_eq!(ready["rank"], 2);
    send(
        &mut actor,
        &json!({"type":"set_account_roles","username":target,"roles":[roles[1]]}),
    )
    .await;
    assert_eq!(next(&mut actor).await["type"], "error");
    send(
        &mut actor,
        &json!({"type":"set_role_override","room":room,"role":default_id,"allow":0,"deny":0}),
    )
    .await;
    assert_eq!(next(&mut actor).await["type"], "error");
    sqlx::query("DELETE FROM pc_roles WHERE id IN (?,?)")
        .bind(roles[0])
        .bind(roles[1])
        .execute(&pool)
        .await
        .unwrap();
    let (_, ready) = connect(&url, &manager, false).await;
    assert_eq!(ready["rank"], 0);
    assert_eq!(
        ready["permissions"].as_u64().unwrap() & perms::MANAGE_ROLES,
        0
    );
}

#[tokio::test]
#[ignore = "requires PRIVATECHAT_TEST_DATABASE_URL pointing to a disposable MariaDB database"]
async fn token_renews_only_before_expiry_and_logout_revokes_shared_session() {
    let (_server, url, pool) = test_server().await;
    let name = format!("session_{}", &Uuid::new_v4().simple().to_string()[..16]);
    let (mut first, ready) = connect(&url, &name, true).await;
    let token = ready["token"].as_str().unwrap();
    let (_, second) = connect(&url, &name, false).await;
    let lifetime = |token: String| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_,i64>("SELECT TIMESTAMPDIFF(SECOND, UTC_TIMESTAMP(6),expires_at) FROM pc_sessions WHERE token_hash=UNHEX(SHA2(?,256))")
                .bind(token).fetch_one(&pool).await.unwrap()
        }
    };
    let resume = |token: String, username: String| {
        let url = url.clone();
        async move {
            let (mut socket, _) = connect_async(url).await.unwrap();
            send(
                &mut socket,
                &json!({"type":"resume_session","username":username,"token":token}),
            )
            .await;
            let event = next(&mut socket).await;
            (socket, event["type"].as_str().unwrap().to_owned())
        }
    };
    let month = 30 * 86400;
    assert!((month - 10..=month).contains(&lifetime(token.to_string()).await));
    sqlx::query("UPDATE pc_sessions SET expires_at=UTC_TIMESTAMP(6)+INTERVAL 1 DAY WHERE token_hash=UNHEX(SHA2(?,256))")
        .bind(token).execute(&pool).await.unwrap();
    assert_eq!(
        resume(token.into(), "different_user".into()).await.1,
        "session_expired"
    );
    let (mut resumed, kind) = resume(token.into(), name.clone()).await;
    assert_eq!(kind, "ready");
    assert!((month - 10..=month).contains(&lifetime(token.to_string()).await));
    send(&mut resumed, &json!({"type":"logout"})).await;
    assert_eq!(next(&mut resumed).await["type"], "logged_out");
    assert_eq!(next(&mut first).await["type"], "session_expired");
    assert_eq!(
        resume(token.into(), name.clone()).await.1,
        "session_expired"
    );
    let other = second["token"].as_str().unwrap();
    assert_eq!(resume(other.into(), name.clone()).await.1, "ready");
    sqlx::query("UPDATE pc_sessions SET expires_at=UTC_TIMESTAMP(6)-INTERVAL 1 SECOND WHERE token_hash=UNHEX(SHA2(?,256))")
        .bind(other).execute(&pool).await.unwrap();
    assert_eq!(resume(other.into(), name).await.1, "session_expired");
}

#[tokio::test]
#[ignore = "requires PRIVATECHAT_TEST_DATABASE_URL pointing to a disposable MariaDB database"]
async fn one_connection_receives_multiple_rooms_and_recovers_after_disconnect() {
    let (_server, url, pool) = test_server().await;
    let mut insert = sqlx::QueryBuilder::new("INSERT INTO pc_rooms (name, public) ");
    insert.push_values(1..=100, |mut row, i| {
        row.push_bind(format!("Integration-{i:03}")).push_bind(true);
    });
    insert
        .push(" ON DUPLICATE KEY UPDATE public=TRUE")
        .build()
        .execute(&pool)
        .await
        .unwrap();
    let unique = Uuid::new_v4().simple().to_string();
    let reader = format!("reader_{}", &unique[..16]);
    let (mut alice, ready) = connect(&url, &format!("writer_{}", &unique[..16]), true).await;
    let (mut bob, initial) = connect(&url, &reader, true).await;
    let rooms = ready["rooms"].as_array().unwrap();
    assert!(rooms.len() >= 100);
    let first = rooms[0]["id"].clone();
    let second = rooms[1]["id"].clone();
    // Bob never selects or subscribes to either channel.
    for room in rooms
        .iter()
        .filter(|r| r["voice_channel"] != true)
        .take(100)
        .map(|r| &r["id"])
    {
        let post = json!({"type":"send", "room":room, "request_id":Uuid::new_v4().to_string(), "body":"Prueba multicanal"});
        send(&mut alice, &post).await;
        let own = next(&mut alice).await;
        assert_eq!(own["type"], "message", "{own}");
        assert_eq!(own["message"]["room"], *room);
        assert_eq!(next(&mut bob).await, own);
        // Retries acknowledge the same row to the sender only.
        send(&mut alice, &post).await;
        assert_eq!(next(&mut alice).await, own);
        // Two acknowledged posts per room share the normal five-post/second limit.
        tokio::time::sleep(Duration::from_millis(405)).await;
    }
    bob.close(None).await.unwrap();
    let (mut bob, snapshot) = connect(&url, &reader, false).await;
    for id in [&first, &second] {
        let room = snapshot["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| &r["id"] == id)
            .unwrap();
        let baseline = initial["rooms"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| &r["id"] == id)
            .unwrap();
        assert_eq!(
            room["unread"].as_i64(),
            baseline["unread"].as_i64().map(|n| n + 1)
        );
        send(&mut bob, &json!({"type":"history","room":id})).await;
        let page = next(&mut bob).await;
        assert_eq!(page["type"], "history", "{page}");
        assert_eq!(
            page["messages"].as_array().unwrap().last().unwrap()["id"],
            room["latest"]
        );
    }
    // Recover more than one page after a disconnect without replaying the cursor.
    let mut backlog =
        sqlx::QueryBuilder::new("INSERT INTO pc_messages(room_id,author_id,request_id,body) ");
    backlog.push_values(0..105, |mut row, i| {
        row.push_bind(first.as_u64().unwrap())
            .push_bind(ready["account"].as_u64().unwrap())
            .push_bind(Uuid::new_v4().to_string())
            .push_bind(format!("offline {i}"));
    });
    backlog.build().execute(&pool).await.unwrap();
    let mut cursor = snapshot["rooms"][0]["latest"].as_u64().unwrap();
    let mut count = 0;
    for expected in [50, 50, 5] {
        send(
            &mut bob,
            &json!({"type":"history","room":first,"after":cursor}),
        )
        .await;
        let page = next(&mut bob).await;
        assert_eq!(page["after"], cursor);
        let messages = page["messages"].as_array().unwrap();
        assert_eq!(messages.len(), expected);
        for message in messages {
            let id = message["id"].as_u64().unwrap();
            assert!(id > cursor);
            assert_eq!(message["body"], format!("offline {count}"));
            count += 1;
            cursor = id;
        }
    }
    let (mut other_device, _) = connect(&url, &reader, false).await;
    let through = cursor;
    send(
        &mut bob,
        &json!({"type":"read","room":first,"through":through}),
    )
    .await;
    let read = next(&mut bob).await;
    assert_eq!(read["type"], "read", "{read}");
    assert_eq!(read["unread"], 0);
    assert_eq!(next(&mut other_device).await, read);
    send(&mut bob, &json!({"type":"history","room":0})).await;
    assert_eq!(next(&mut bob).await["type"], "error");
    for mut client in [alice, bob, other_device] {
        client.close(None).await.unwrap();
    }
}
