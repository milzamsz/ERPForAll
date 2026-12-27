// SPDX-License-Identifier: MIT OR Apache-2.0
//! The links inside a campaign email, opened by a recipient's browser on the served program.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

#[path = "support/multiuser_fixture.rs"]
mod multiuser_fixture;
#[path = "support/native_http.rs"]
mod native_http;

use multiuser_fixture::{install_modules, run};
use std::time::{Duration, Instant};

const LINK: &str = "0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a0a";
const OPEN: &str = "0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b0b";
const CLICK: &str = "0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c0c";
const OPT_OUT: &str = "0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d0d";

fn header<'a>(reply: &'a native_http::Reply, name: &str) -> &'a str {
    &reply.headers[name][0]
}

#[test]
fn recipients_unsubscribe_and_follow_links_that_carry_added_parameters() {
    run(|fixture| {
        let native = fixture.native;
        let installed = install_modules(native, &["mass_mailing"]);
        assert_eq!(installed.status, 200, "{}", installed.body);
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime
            .block_on(native.client.batch_execute(&format!(
                "WITH company AS (SELECT min(id) AS id FROM res_company),
                 list AS (INSERT INTO mailing_list(name,company_id) SELECT 'News',id FROM company RETURNING id,company_id),
                 contact AS (INSERT INTO mailing_contact(name,list_id,email,consent,subscribed_at)
                   SELECT 'Rina',id,'rina@example.test',true,now() FROM list RETURNING id),
                 link AS (INSERT INTO link_tracker(name,company_id,destination,code,click_count,active)
                   SELECT 'Offer',id,'https://shop.example.test/offer?size=1','{LINK}',0,true FROM company RETURNING id),
                 template AS (INSERT INTO mail_document_template(name,code,subject,body)
                   VALUES ('News','mailing.news','{{\"en_US\":\"News\"}}','{{\"en_US\":\"Hello\"}}') RETURNING id),
                 campaign AS (INSERT INTO mailing_mailing(name,company_id,list_id,template_id,tracked_link_id,state)
                   SELECT 'News',list.company_id,list.id,template.id,link.id,'queued' FROM list,template,link RETURNING id)
                 INSERT INTO mailing_trace(mailing_id,contact_id,open_code,click_code,unsubscribe_hash,open_count,click_count,create_date)
                 SELECT campaign.id,contact.id,'{OPEN}','{CLICK}',encode(sha256(convert_to('{OPT_OUT}','UTF8')),'hex'),0,0,now() FROM campaign,contact",
            )))
            .unwrap();
        let number = |sql: &str| -> i64 {
            runtime
                .block_on(native.client.query_one(sql, &[]))
                .unwrap()
                .get(0)
        };
        let get = |path: &str| native_http::request(native.port, "GET", path, &[], "");

        // Social networks and mail scanners append their own parameters to a link.
        for path in [
            format!("/erp/mailing/l/{LINK}?fbclid=IwAR0"),
            format!("/erp/mailing/c/{CLICK}?utm_id=7&mc_eid=x"),
        ] {
            let reply = get(&path);
            assert_eq!(reply.status, 302, "{path}: {}", reply.body);
            assert_eq!(
                header(&reply, "location"),
                "https://shop.example.test/offer?size=1"
            );
            assert_eq!(header(&reply, "referrer-policy"), "no-referrer");
        }
        let pixel = native_http::request_bytes(
            native.port,
            "GET",
            &format!("/erp/mailing/o/{OPEN}?x=1"),
            &[],
            b"",
            Duration::from_secs(30),
        );
        assert_eq!(pixel.status, 200);
        assert_eq!(number("SELECT click_count::bigint FROM link_tracker"), 2);
        assert_eq!(
            number("SELECT (click_count*10+open_count)::bigint FROM mailing_trace"),
            11
        );

        // Two readers click the same offer at once: the second waits, then counts too.
        runtime
            .block_on(
                native
                    .client
                    .batch_execute("BEGIN; UPDATE link_tracker SET click_count=click_count+1"),
            )
            .unwrap();
        let port = native.port;
        let waiting = std::thread::spawn(move || {
            native_http::request(port, "GET", &format!("/erp/mailing/l/{LINK}"), &[], "")
        });
        let observer = runtime.block_on(native.db.client()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        while !runtime
            .block_on(observer.query_one(
                "SELECT EXISTS(SELECT FROM pg_stat_activity WHERE datname=current_database()
                    AND wait_event_type='Lock' AND query LIKE '%link_tracker%')",
                &[],
            ))
            .unwrap()
            .get::<_, bool>(0)
        {
            assert!(
                Instant::now() < deadline,
                "the second click never waited for the first"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
        runtime
            .block_on(native.client.batch_execute("COMMIT"))
            .unwrap();
        let reply = waiting.join().unwrap();
        assert_eq!(reply.status, 302, "{}", reply.body);
        assert_eq!(number("SELECT click_count::bigint FROM link_tracker"), 4);

        // The campaign labels only what the link and its address leave open.
        runtime
            .block_on(native.client.batch_execute(
                "WITH source AS (INSERT INTO utm_source(name,active) VALUES ('News',true) RETURNING id),
                 label AS (INSERT INTO utm_campaign(name,active) VALUES ('Workshop',true),('Lebaran',true) RETURNING id,name),
                 campaign AS (UPDATE mailing_mailing SET source_id=source.id,campaign_id=label.id
                   FROM source,label WHERE label.name='Workshop')
                 UPDATE link_tracker SET destination='https://shop.example.test/promo?utm_campaign=ramadan&size=1'",
            ))
            .unwrap();
        let clicked = || {
            let reply = get(&format!("/erp/mailing/c/{CLICK}"));
            assert_eq!(reply.status, 302, "{}", reply.body);
            header(&reply, "location").to_owned()
        };
        assert_eq!(
            clicked(),
            "https://shop.example.test/promo?utm_campaign=ramadan&size=1&utm_source=News"
        );
        runtime
            .block_on(native.client.batch_execute(
                "UPDATE link_tracker SET campaign_id=(SELECT id FROM utm_campaign WHERE name='Lebaran')",
            ))
            .unwrap();
        assert_eq!(
            clicked(),
            "https://shop.example.test/promo?size=1&utm_source=News&utm_campaign=Lebaran"
        );

        // Without `same-origin` a browser posts the page's own form with `Origin: null`.
        let path = format!("/erp/mailing/u/{OPT_OUT}?utm_id=7");
        let page = get(&path);
        assert_eq!(page.status, 200, "{}", page.body);
        assert!(page.body.contains("<form method=post>"));
        assert_eq!(header(&page, "referrer-policy"), "same-origin");
        let post = |origin: &str| {
            native_http::request(
                native.port,
                "POST",
                &path,
                &[
                    ("origin", origin),
                    ("content-type", "application/x-www-form-urlencoded"),
                ],
                "",
            )
        };
        let subscribed =
            "SELECT count(*) FROM mailing_contact WHERE consent AND unsubscribed_at IS NULL";
        assert_eq!(post("null").status, 403);
        assert_eq!(post("https://elsewhere.example.test").status, 403);
        assert_eq!(number(subscribed), 1);
        let recorded = post(&format!("http://127.0.0.1:{}", native.port));
        assert_eq!(recorded.status, 200, "{}", recorded.body);
        assert_eq!(number(subscribed), 0);
        assert_eq!(
            number(
                "SELECT count(*) FROM mailing_trace t JOIN mailing_contact c ON c.id=t.contact_id
                  WHERE t.unsubscribed_at IS NOT NULL AND c.unsubscribed_at IS NOT NULL AND NOT c.consent"
            ),
            1
        );

        // A mail program posts its one-click request itself, without an origin or a form page.
        runtime
            .block_on(
                native
                    .client
                    .batch_execute("UPDATE mailing_contact SET consent=true,unsubscribed_at=NULL"),
            )
            .unwrap();
        let recorded = native_http::request(
            native.port,
            "POST",
            &format!("/erp/mailing/u/{OPT_OUT}"),
            &[("content-type", "application/x-www-form-urlencoded")],
            "List-Unsubscribe=One-Click",
        );
        assert_eq!(recorded.status, 200, "{}", recorded.body);
        assert_eq!(number(subscribed), 0);
        drop(observer);
    });
}
