//! Interpret hello replies and monitored topology for shell presentation.

use mongodb::{ServerType, TopologyType};
use rquickjs::{Coerced, Object, Result, Value};

pub(crate) enum Topology {
    Router,
    Replica { name: String, role: &'static str },
    Standalone,
}

impl Topology {
    pub(crate) fn from_monitor(kind: TopologyType, name: Option<String>, server: Option<ServerType>) -> Option<Self> {
        let role = match (kind, server) {
            (TopologyType::Sharded | TopologyType::LoadBalanced, _)
            | (TopologyType::Single, Some(ServerType::Mongos)) => {
                return Some(Self::Router);
            }
            (TopologyType::Single, Some(ServerType::Standalone)) => return Some(Self::Standalone),
            (TopologyType::ReplicaSetWithPrimary, _) | (TopologyType::Single, Some(ServerType::RsPrimary)) => "primary",
            (TopologyType::ReplicaSetNoPrimary | TopologyType::Single, Some(ServerType::RsSecondary)) => "secondary",
            (TopologyType::Single, Some(ServerType::RsArbiter)) => "arbiter",
            (TopologyType::Single, Some(ServerType::RsOther)) => "other",
            _ => return None,
        };
        Some(Self::Replica { name: name?, role })
    }

    pub(crate) fn from_hello(hello: &Object<'_>) -> Result<Self> {
        if is_mongos(hello)? {
            Ok(Self::Router)
        } else if let Some(name) = replica_name(hello)? {
            Ok(Self::Replica { name, role: role(hello)? })
        } else {
            Ok(Self::Standalone)
        }
    }
}

pub(crate) fn direct_display(uri: &str) -> bool {
    use crate::connection_string::{parameters, split_query};
    // Keep the shell's prefix match for directConnection while reading the
    // individual URI parameters.
    split_query(uri).1.is_some_and(|query| {
        parameters(query).any(|param| {
            param.name.eq_ignore_ascii_case("directConnection")
                && param.value.get(..4).is_some_and(|value| value.eq_ignore_ascii_case("true"))
        })
    })
}

fn role(hello: &Object<'_>) -> Result<&'static str> {
    for (field, role) in [
        ("isWritablePrimary", "primary"),
        ("ismaster", "primary"),
        ("secondary", "secondary"),
        ("arbiterOnly", "arbiter"),
    ] {
        if hello.get::<_, Coerced<bool>>(field)?.0 {
            return Ok(role);
        }
    }
    Ok("other")
}

pub(crate) fn is_mongos(hello: &Object<'_>) -> Result<bool> {
    Ok(hello
        .get::<_, Value>("msg")?
        .as_string()
        .is_some_and(|value| value.to_string().is_ok_and(|value| value == "isdbgrid")))
}

fn replica_name(hello: &Object<'_>) -> Result<Option<String>> {
    let value: Value = hello.get("setName")?;
    if value.get::<Coerced<bool>>()?.0 {
        Ok(Some(value.get::<Coerced<String>>()?.0))
    } else {
        Ok(None)
    }
}
