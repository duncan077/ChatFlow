use anyhow::{Context, Result, ensure};
use reqwest::{
    Client, Url,
    dns::{Addrs, Name, Resolve, Resolving},
    redirect::Policy,
};
use serde_json::{Value, json};
use std::{
    net::{IpAddr, Ipv4Addr, SocketAddr},
    sync::{Arc, OnceLock},
    time::Duration,
};

fn public(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    // HTTPS previews dial a pinned public IPv4 address. Reject special-use networks as well as LANs.
    !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_documentation()
        && a != 0
        && a < 224
        && !(a == 100 && (64..=127).contains(&b))
        && !(a == 192 && ((b == 0 && c == 0) || (b == 88 && c == 99)))
        && !(a == 198 && (b == 18 || b == 19))
}

struct PublicIpv4Resolver;

impl Resolve for PublicIpv4Resolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_owned();
        Box::pin(async move {
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), 443))
                .await?
                .filter(|a| matches!(a.ip(), IpAddr::V4(ip) if public(ip)))
                .collect();
            if addrs.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "El sitio no tiene una dirección pública.",
                )) as _);
            }
            let iter: Addrs = Box::new(addrs.into_iter());
            Ok(iter)
        })
    }
}

static CLIENT: OnceLock<Client> = OnceLock::new();

fn client() -> Result<&'static Client> {
    if let Some(c) = CLIENT.get() {
        return Ok(c);
    }
    let built = Client::builder()
        .no_proxy()
        .redirect(Policy::none())
        .timeout(Duration::from_secs(5))
        .dns_resolver(Arc::new(PublicIpv4Resolver))
        .build()?;
    let _ = CLIENT.set(built);
    Ok(CLIENT.get().expect("preview client initialized"))
}

pub async fn fetch(input: &str) -> Result<Value> {
    let url = Url::parse(input)?;
    ensure!(
        input.len() <= 2048
            && url.scheme() == "https"
            && url.port_or_known_default() == Some(443)
            && url.username().is_empty()
            && url.password().is_none(),
        "Enlace incompatible."
    );
    let id = youtube_id(&url);
    let target = if let Some(id) = &id {
        let mut endpoint = Url::parse("https://www.youtube.com/oembed")?;
        endpoint
            .query_pairs_mut()
            .append_pair("url", &format!("https://www.youtube.com/watch?v={id}"))
            .append_pair("format", "json");
        endpoint
    } else {
        url.clone()
    };
    let host = target.domain().context("Se requiere un dominio HTTPS.")?;
    let mut res = client()?
        .get(target.clone())
        .header(
            "Accept",
            if id.is_some() {
                "application/json"
            } else {
                "text/html"
            },
        )
        .send()
        .await?;
    ensure!(
        res.status().is_success()
            && res
                .headers()
                .get("content-type")
                .and_then(|v| v.to_str().ok())
                .is_some_and(|s| s.starts_with(if id.is_some() {
                    "application/json"
                } else {
                    "text/html"
                })),
        "El sitio no entregó una página HTML."
    );
    let mut head = Vec::new();
    while head.len() < 128 * 1024 {
        let Some(chunk) = res.chunk().await? else {
            break;
        };
        let prev_len = head.len();
        let take = chunk.len().min(128 * 1024 - prev_len);
        head.extend_from_slice(&chunk[..take]);
        if id.is_none() {
            let start = prev_len.saturating_sub(6);
            if head[start..]
                .windows(7)
                .any(|w| w.eq_ignore_ascii_case(b"</head>"))
            {
                break;
            }
        }
    }
    if let Some(id) = id {
        let meta: Value = serde_json::from_slice(&head)?;
        return Ok(
            json!({"url":input,"site":"YouTube","title":meta["title"].as_str().unwrap_or("YouTube").chars().take(160).collect::<String>(),
            "description":meta["author_name"].as_str().unwrap_or("").chars().take(120).collect::<String>(),"thumbnail":format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg")}),
        );
    }
    let html = String::from_utf8_lossy(&head);
    let doc = dom_query::Document::from(html.as_ref());
    let title = doc
        .select_single("meta[property='og:title']")
        .attr("content")
        .unwrap_or_else(|| doc.select_single("title").text());
    let description = doc
        .select_single("meta[property='og:description'], meta[name='description']")
        .attr("content")
        .unwrap_or_default();
    Ok(
        json!({"url":input,"site":host,"title":title.trim().chars().take(160).collect::<String>(),
        "description":description.trim().chars().take(350).collect::<String>()}),
    )
}
fn youtube_id(url: &Url) -> Option<String> {
    let mut path = url.path_segments()?;
    let first = path.next()?;
    let id = match url.domain()? {
        "youtu.be" => first.to_owned(),
        "youtube.com" | "www.youtube.com" | "m.youtube.com" => match first {
            "shorts" | "embed" | "live" => path.next()?.to_owned(),
            "watch" => url.query_pairs().find(|(k, _)| k == "v")?.1.into_owned(),
            _ => return None,
        },
        _ => return None,
    };
    (id.len() == 11
        && id
            .bytes()
            .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_'))
    .then_some(id)
}
