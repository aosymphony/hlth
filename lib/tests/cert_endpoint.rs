//! THE CERTIFICATE PROBE'S HANDSHAKE against an OpenSSL `s_server` on
//! loopback (fndn-tls testkit): the end date is the certificate's, a chain
//! under a named CA verifies, and every way it does not is named with the
//! code an operator knows from `openssl verify`.

use std::process::Command;
use std::time::Duration;

use chrono::Utc;
use fndn_tls::testkit::{CertKind, Mode, OpensslServer, TestPki};
use hlth_lib::config::{Certificate, Thresholds};
use hlth_lib::probes::{self, Trust};
use hlth_lib::Status;

const GROUPS: &str = "X25519MLKEM768:X25519";
const LIMIT: Duration = Duration::from_secs(10);

fn enddate_of(pem: &std::path::Path) -> String {
    let o = Command::new("openssl").args(["x509", "-noout", "-enddate", "-in"]).arg(pem).output().unwrap();
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn ca(pki: &TestPki) -> Trust {
    Trust::new(&[pki.ca_pem.to_str().unwrap()])
}

#[test]
fn the_end_date_and_the_codes() {
    fndn_tls::require_openssl_pqc!();
    let pki = TestPki::new(CertKind::EcdsaP256).unwrap();
    let serve = || OpensslServer::start(&pki, GROUPS, Mode::Raw).unwrap();

    // verified under the named CA: the end date is what openssl reads from the file
    let srv = serve();
    let ep = srv.addr.to_string();
    let (end, code) = probes::endpoint_certificate(&ep, "localhost", &ca(&pki), "", LIMIT).unwrap();
    assert_eq!(code, Some(0));
    assert_eq!(probes::parse_not_after(&end), probes::parse_not_after(&enddate_of(&pki.cert_pem)));
    assert!(probes::parse_not_after(&end).is_some());

    // the address is a name of the leaf too (and `[v6]`-style brackets are taken off)
    let srv = serve();
    assert_eq!(probes::endpoint_certificate(&srv.addr.to_string(), "127.0.0.1", &ca(&pki), "", LIMIT).unwrap().1, Some(0));

    // a name the leaf does not carry: 62 by name, 64 by address
    let srv = serve();
    assert_eq!(probes::endpoint_certificate(&srv.addr.to_string(), "ao.example.org", &ca(&pki), "", LIMIT).unwrap().1, Some(62));
    let srv = serve();
    assert_eq!(probes::endpoint_certificate(&srv.addr.to_string(), "127.0.0.9", &ca(&pki), "", LIMIT).unwrap().1, Some(64));

    // the system's store alone does not know the test CA — the chain is read all the same
    let srv = serve();
    let (end2, code) = probes::endpoint_certificate(&srv.addr.to_string(), "localhost", &Trust::default(), "", LIMIT).unwrap();
    assert_eq!((code, end2), (Some(20), end));

    // a CA of the same name that did not sign it
    let other = TestPki::new(CertKind::EcdsaP256).unwrap();
    let srv = serve();
    assert_eq!(probes::endpoint_certificate(&srv.addr.to_string(), "localhost", &ca(&other), "", LIMIT).unwrap().1, Some(7));
    drop(srv);
}

#[test]
fn a_self_signed_and_an_expired_certificate() {
    fndn_tls::require_openssl_pqc!();
    // the CA's own certificate served as the leaf: self-signed (18)
    let mut pki = TestPki::new(CertKind::EcdsaP256).unwrap();
    let (leaf, key) = (pki.cert_pem.clone(), pki.key_pem.clone());
    pki.cert_pem = pki.ca_pem.clone();
    pki.key_pem = pki.dir.join("ca.key");
    let srv = OpensslServer::start(&pki, GROUPS, Mode::Raw).unwrap();
    assert_eq!(probes::endpoint_certificate(&srv.addr.to_string(), "localhost", &Trust::default(), "", LIMIT).unwrap().1, Some(18));
    drop(srv);
    pki.cert_pem = leaf;
    pki.key_pem = key;
    // expired: the date is read, the code is 10
    let o = Command::new("openssl")
        .current_dir(&pki.dir)
        .args(["x509", "-req", "-in", "leaf.csr", "-CA", "ca.pem", "-CAkey", "ca.key", "-CAcreateserial", "-out", "leaf.pem", "-extfile", "leaf.ext"])
        .args(["-not_before", "20200101000000Z", "-not_after", "20200102000000Z"])
        .output()
        .unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let srv = OpensslServer::start(&pki, GROUPS, Mode::Raw).unwrap();
    let (end, code) = probes::endpoint_certificate(&srv.addr.to_string(), "localhost", &ca(&pki), "", LIMIT).unwrap();
    assert_eq!((end.as_str(), code), ("notAfter=Jan 02 00:00:00 2020 GMT", Some(10)));
}

#[test]
fn the_check_an_operator_reads() {
    fndn_tls::require_openssl_pqc!();
    let pki = TestPki::new(CertKind::EcdsaP256).unwrap();
    let t = Thresholds { cert_warn_days: 1.5, cert_fail_days: 0.5, probe_timeout_s: 10, ..Thresholds::default() };
    let cert = |ep: &str, ca: &str, name: &str| Certificate { endpoint: ep.into(), ca_file: ca.into(), servername: name.into(), ..Certificate::default() };
    let ca_file = pki.ca_pem.to_str().unwrap();

    let srv = OpensslServer::start(&pki, GROUPS, Mode::Raw).unwrap();
    let ep = srv.addr.to_string();
    let c = probes::certificate(&cert(&ep, ca_file, "localhost"), &t, Utc::now());
    assert_eq!(c.status, Status::Pass, "{}", c.output);
    assert!(c.output.starts_with(&format!("{ep}: expires ")) && !c.output.contains("not verified"), "{}", c.output);

    // the default server name is the endpoint's host
    let srv = OpensslServer::start(&pki, GROUPS, Mode::Raw).unwrap();
    let c = probes::certificate(&cert(&srv.addr.to_string(), ca_file, ""), &t, Utc::now());
    assert_eq!(c.status, Status::Pass, "{}", c.output);

    // not proven against the system's store alone: warn; wrong against a named CA: fail
    let srv = OpensslServer::start(&pki, GROUPS, Mode::Raw).unwrap();
    let c = probes::certificate(&cert(&srv.addr.to_string(), "", "localhost"), &t, Utc::now());
    assert_eq!(c.status, Status::Warn, "{}", c.output);
    assert!(c.output.contains("chain not verified (code 20: unable to get local issuer certificate"), "{}", c.output);
    let srv = OpensslServer::start(&pki, GROUPS, Mode::Raw).unwrap();
    let c = probes::certificate(&cert(&srv.addr.to_string(), ca_file, "ao.example.org"), &t, Utc::now());
    assert_eq!(c.status, Status::Fail, "{}", c.output);
    assert!(c.output.contains("name not verified (code 62: hostname mismatch"), "{}", c.output);
    drop(srv);

    // no certificate: nothing listens, a protocol the probe does not start, a CA file that is not there
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let dead = l.local_addr().unwrap().to_string();
    drop(l);
    let c = probes::certificate(&cert(&dead, ca_file, "localhost"), &t, Utc::now());
    assert_eq!(c.status, Status::Fail);
    assert!(c.output.starts_with(&format!("{dead}: no certificate — connect: ")), "{}", c.output);
    let c = probes::certificate(&Certificate { starttls: "xmpp".into(), ..cert(&dead, ca_file, "localhost") }, &t, Utc::now());
    assert!(c.output.contains("starttls `xmpp` is not known (postgres, smtp, imap, pop3)"), "{}", c.output);
    let c = probes::certificate(&cert(&dead, "/nonexistent/ca.pem", "localhost"), &t, Utc::now());
    assert!(c.status == Status::Fail && c.output.contains("not verifiable"), "{}", c.output);
}

#[test]
fn a_database_link_starts_tls_the_postgres_way() {
    use std::io::{Read, Write};
    fndn_tls::require_openssl_pqc!();
    let pki = TestPki::new(CertKind::EcdsaP256).unwrap();
    let srv = OpensslServer::start(&pki, GROUPS, Mode::Raw).unwrap();
    let backend = srv.addr;
    // a front that answers the SSLRequest, then hands the connection to the TLS server
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let front = l.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut req = [0u8; 8];
        c.read_exact(&mut req).unwrap();
        assert_eq!(req, [0, 0, 0, 8, 0x04, 0xd2, 0x16, 0x2f]);
        c.write_all(b"S").unwrap();
        let mut b = std::net::TcpStream::connect(backend).unwrap();
        let (mut c2, mut b2) = (c.try_clone().unwrap(), b.try_clone().unwrap());
        std::thread::spawn(move || {
            let _ = std::io::copy(&mut c2, &mut b2);
        });
        let _ = std::io::copy(&mut b, &mut c);
    });
    let (end, code) = probes::endpoint_certificate(&front, "localhost", &ca(&pki), "postgres", LIMIT).unwrap();
    assert_eq!(code, Some(0));
    assert_eq!(probes::parse_not_after(&end), probes::parse_not_after(&enddate_of(&pki.cert_pem)));
}
