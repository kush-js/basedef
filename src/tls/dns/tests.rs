//! Exercise the production HTTP client against an isolated, scripted zone.

use super::*;
use crate::tls::{Tls, check_origin};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
};

const NAME: &str = "api.example.org";
const ID: &str = "123456789abcdef0123456789abcdef0";

fn origin() -> Origin {
    Origin {
        owner: owner("demo", "edge", "key-a"),
        peers: BTreeSet::from([owner("demo", "other", "key-b")]),
        ips: vec!["1.1.1.1".parse().unwrap()],
        proxied: true,
    }
}

#[tokio::test]
async fn disabled_dns_never_resolves_credentials_or_discovers_an_ip() -> Result<()> {
    let temp = tempfile::tempdir()?;
    let ctx = crate::agent::test_context(temp.path())?;
    let m: Manifest = serde_json::from_value(
        json!({"base":"demo", "hosts":{"edge":{"address":"deploy@100.64.0.10"}}}),
    )?;
    let mut tls: Tls = serde_json::from_value(json!({
        "cloudflare":{"zone_id":ID,"token":"file:///missing-token","proxied":false}
    }))?;
    check_origin(&ctx, &m, &tls, [NAME].into_iter()).await?;
    tls.cloudflare.as_mut().unwrap().manage_dns = true;
    let err = check_origin(&ctx, &m, &tls, [NAME].into_iter())
        .await
        .unwrap_err();
    assert!(err.to_string().contains("opening agent secret file"));
    Ok(())
}

#[test]
fn refuse_takeovers_even_when_the_address_matches() {
    let target = origin();
    let mut valid = json!({"id":ID,"type":"A","name":NAME,"content":"1.1.1.1","proxied":true,"comment":target.owner});
    let mut changes = Changes::default();
    target.plan(NAME, &[valid.clone()], &mut changes).unwrap();
    assert!(changes.posts.is_empty() && changes.patches.is_empty());
    assert!(
        target
            .plan(NAME, &[valid.clone(), valid.clone()], &mut changes)
            .is_err()
    );
    for comment in [
        Value::Null,
        json!("operator"),
        json!(owner("other", "edge", "key-a")),
        json!(owner("demo", "edge", "new-key")),
    ] {
        valid["comment"] = comment;
        assert!(target.plan(NAME, &[valid.clone()], &mut changes).is_err());
    }
    valid["comment"] = json!(target.owner);
    for (key, value) in [
        ("type", json!("CNAME")),
        ("name", json!("other.example.org")),
        ("id", json!("../bad")),
    ] {
        let mut record = valid.clone();
        record[key] = value;
        assert!(target.plan(NAME, &[record], &mut changes).is_err());
    }
    let v6 = json!({"type":"AAAA","name":NAME,"id":ID,"content":"2606:4700::1111","proxied":true,"comment":target.owner});
    assert!(target.plan(NAME, &[v6], &mut changes).is_err());
    assert!(changes.posts.is_empty() && changes.patches.is_empty());
}

#[test]
fn pinned_peer_keeps_its_own_record() -> Result<()> {
    let target = origin();
    let mut peer = json!({"name":NAME, "type":"A", "content":"8.8.8.8", "proxied":true,
        "id":ID,"comment":owner("demo","other","key-b")});
    let mut changes = Changes::default();
    target.plan(NAME, &[peer.clone()], &mut changes)?;
    assert_eq!(changes.posts[0]["content"], "1.1.1.1");
    assert!(changes.patches.is_empty());
    peer["content"] = json!("1.1.1.1");
    assert!(target.plan(NAME, &[peer], &mut Changes::default()).is_err());
    Ok(())
}

struct Exchange(&'static str, Value, Value);

async fn publish(target: &Origin, names: &[&str], steps: Vec<Exchange>) -> Result<usize> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let zone = Zone {
        url: format!("http://{}/zone", listener.local_addr()?),
        token: "test-only".into(),
        http: reqwest::Client::builder().no_proxy().build()?,
    };
    let server = async move {
        for Exchange(endpoint, expected, response) in steps {
            let (socket, _) = listener.accept().await.unwrap();
            let mut reader = BufReader::new(socket);
            let mut headers = String::new();
            while !headers.ends_with("\r\n\r\n") {
                assert_ne!(reader.read_line(&mut headers).await.unwrap(), 0);
            }
            assert!(
                headers.starts_with(&format!("{endpoint} HTTP/1.1\r\n")),
                "{headers}"
            );
            assert!(headers.contains("authorization: Bearer test-only\r\n"));
            if !expected.is_null() {
                let size: usize = headers
                    .lines()
                    .find_map(|s| s.strip_prefix("content-length: "))
                    .unwrap()
                    .parse()
                    .unwrap();
                let mut body = vec![0; size];
                reader.read_exact(&mut body).await.unwrap();
                assert_eq!(serde_json::from_slice::<Value>(&body).unwrap(), expected);
            }
            let body = response.to_string();
            let response = format!(
                "HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                body.len()
            );
            reader
                .get_mut()
                .write_all(response.as_bytes())
                .await
                .unwrap();
        }
    };
    let client = async {
        zone.validate_names(names.iter().copied()).await?;
        zone.publish(target, names).await
    };
    let (_, result) = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        tokio::join!(server, client)
    })
    .await?;
    result
}

fn zone_info() -> Exchange {
    Exchange(
        "GET /zone",
        Value::Null,
        json!({"success":true,"result":{"name":"example.org"}}),
    )
}

fn page(path: &'static str, number: u32, total: usize, rows: Value) -> Exchange {
    Exchange(
        path,
        Value::Null,
        json!({"success":true,"result_info":{"page":number,"total_count":total},"result":rows}),
    )
}

const FIRST: &str = "GET /zone/dns_records?name=api.example.org&per_page=100&page=1";

#[tokio::test]
async fn one_batch_updates_ipv4_and_creates_ipv6_without_touching_txt() -> Result<()> {
    let mut target = origin();
    target.ips.push("2606:4700::1111".parse()?);
    let old = json!({"id":ID,"name":NAME,"type":"A","content":"8.8.8.8","comment":target.owner,"proxied":false});
    let new = json!({"id":ID,"name":NAME,"type":"A","content":"1.1.1.1","comment":target.owner,"proxied":true});
    let v6 = json!({"name":NAME,"type":"AAAA","content":"2606:4700::1111","proxied":true,"comment":target.owner,"ttl":1});
    let batch =
        json!({"posts":[v6], "patches":[{"id":ID,"content":"1.1.1.1","proxied":true,"ttl":1}]});
    let changed = publish(
        &target,
        &[NAME],
        vec![
            zone_info(),
            page(
                FIRST,
                1,
                2,
                json!([{"type":"TXT","name":NAME,"content":"retain"}]),
            ),
            page(
                "GET /zone/dns_records?name=api.example.org&per_page=100&page=2",
                2,
                2,
                json!([old]),
            ),
            Exchange(
                "POST /zone/dns_records/batch",
                batch,
                json!({"success":true,"result":{"posts":[v6],"patches":[new]}}),
            ),
        ],
    )
    .await?;
    assert_eq!(changed, 2);
    let mut v6 = v6;
    v6["id"] = json!("aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let unchanged = publish(
        &target,
        &[NAME],
        vec![zone_info(), page(FIRST, 1, 2, json!([new, v6]))],
    )
    .await?;
    assert_eq!(unchanged, 0);
    Ok(())
}

#[tokio::test]
async fn conflicts_and_incomplete_results_prevent_publication() {
    let target = origin();
    let error = publish(
        &target,
        &[NAME, "www.example.org"],
        vec![
            zone_info(),
            page(FIRST, 1, 0, json!([])),
            page(
                "GET /zone/dns_records?name=www.example.org&per_page=100&page=1",
                1,
                1,
                json!([{"name":"www.example.org","type":"CNAME","content":"external.test"}]),
            ),
        ],
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("CNAME"));
    let error = publish(&target, &["notexample.org"], vec![zone_info()])
        .await
        .unwrap_err();
    assert!(error.to_string().contains("outside Cloudflare zone"));
    let error = publish(
        &target,
        &[NAME],
        vec![zone_info(), page(FIRST, 1, 2, json!([]))],
    )
    .await
    .unwrap_err();
    assert!(error.to_string().contains("incomplete"));
}

#[tokio::test]
async fn failed_writes_require_reconciliation_and_do_not_disclose_response_text() {
    let target = origin();
    let expected = json!({"posts":[{"type":"A","name":NAME,"content":"1.1.1.1","proxied":true,"ttl":1,"comment":target.owner}],"patches":[]});
    for reply in [
        json!({"success":false,"errors":[{"code":1000,"message":"private-response"}]}),
        json!({"success":true,"result":{"posts":[]}}),
    ] {
        let err = publish(
            &target,
            &[NAME],
            vec![
                zone_info(),
                page(FIRST, 1, 0, json!([])),
                Exchange("POST /zone/dns_records/batch", expected.clone(), reply),
            ],
        )
        .await
        .unwrap_err();
        let text = format!("{err:#}");
        assert!(text.contains("Cloudflare"));
        assert!(!text.contains("private-response") && !text.contains("test-only"));
    }
}
