//! Public iroh defaults or an enrolled, relay-only network with no endpoint discovery.

use std::collections::BTreeSet;

use anyhow::{Context as _, Result, ensure};
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayConfig, RelayMode, RelayUrl, TransportAddr,
    address_lookup::{DnsAddressLookup, PkarrResolver},
    dns::DnsResolver,
    endpoint::{Builder, NetReportConfig, PortmapperConfig, presets},
};
use iroh_relay::tls::CaTlsConfig;
use rustls::{
    RootCertStore,
    pki_types::{CertificateDer, pem::PemObject},
};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PrivateIroh {
    relays: BTreeSet<RelayUrl>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ca_pem: Option<String>,
}

impl PrivateIroh {
    pub(crate) fn validate(&self) -> Result<()> {
        ensure!(
            !self.relays.is_empty(),
            "iroh.relays requires at least one HTTPS relay"
        );
        for relay in &self.relays {
            ensure!(
                relay.scheme() == "https"
                    && relay.has_host()
                    && relay.username().is_empty()
                    && relay.password().is_none()
                    && relay.path() == "/"
                    && relay.query().is_none()
                    && relay.fragment().is_none(),
                "iroh.relays must contain HTTPS origins without credentials, paths, queries or fragments"
            );
        }
        if let Some(pem) = &self.ca_pem {
            let mut roots = RootCertStore::empty();
            for cert in ca_roots(pem)? {
                roots
                    .add(cert)
                    .context("iroh.ca_pem contains an invalid certificate")?;
            }
        }
        Ok(())
    }

    fn builder(&self) -> Result<Builder> {
        // A minimal preset never creates a public publisher. Disable even the
        // SDK's public DNS fallback for ordinary relay hostname resolution.
        let relays = self
            .relays
            .iter()
            .cloned()
            .map(|url| RelayConfig::new(url, None))
            .collect();
        let mut probes = NetReportConfig::minimal();
        // Relay latency is measured over HTTPS only, against our relay list.
        probes.https_probes = true;
        let mut builder = Endpoint::builder(presets::Minimal)
            .clear_ip_transports()
            .relay_mode(RelayMode::Custom(relays))
            .dns_resolver(
                DnsResolver::builder()
                    .with_system_defaults()
                    .disable_fallback()
                    .build(),
            )
            .portmapper_config(PortmapperConfig::Disabled)
            .net_report_config(probes);
        if let Some(pem) = &self.ca_pem {
            builder = builder.ca_tls_config(CaTlsConfig::custom_roots(ca_roots(pem)?));
        }
        Ok(builder)
    }
}

fn ca_roots(pem: &str) -> Result<Vec<CertificateDer<'static>>> {
    ensure!(
        !pem.contains("PRIVATE KEY-----"),
        "iroh.ca_pem must not contain a private key"
    );
    let roots = CertificateDer::pem_slice_iter(pem.as_bytes())
        .collect::<Result<Vec<_>, _>>()
        .context("invalid iroh.ca_pem")?;
    ensure!(
        !roots.is_empty(),
        "iroh.ca_pem requires a PEM certificate bundle"
    );
    Ok(roots)
}

pub(crate) fn host(private: Option<&PrivateIroh>) -> Result<Builder> {
    match private {
        Some(private) => private.builder(),
        None => Ok(Endpoint::builder(presets::N0)),
    }
}

pub(crate) fn client(private: Option<&PrivateIroh>) -> Result<Builder> {
    match private {
        Some(private) => private.builder(),
        None => Ok(Endpoint::builder(presets::N0)
            .clear_address_lookup()
            .address_lookup(PkarrResolver::n0_dns())
            .address_lookup(DnsAddressLookup::n0_dns())),
    }
}

pub(crate) fn address(private: Option<&PrivateIroh>, id: EndpointId) -> EndpointAddr {
    match private {
        Some(private) => {
            EndpointAddr::from_parts(id, private.relays.iter().cloned().map(TransportAddr::Relay))
        }
        None => EndpointAddr::new(id),
    }
}
