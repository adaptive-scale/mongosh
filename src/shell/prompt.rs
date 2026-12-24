//! The interactive prompt.

use rquickjs::{Ctx, Result};

use crate::{
    active::Active,
    js::{completion_value, if_ok, properties::own_named_property, state},
    native::{direct_display, prompt_topology, ClientId, Topology},
    pattern::regex,
};

fn topology(client: ClientId, uri: &str) -> String {
    let Some(topology) = prompt_topology(client) else { return String::new() };
    let direct = direct_display(uri);
    match topology {
        Topology::Router => if direct { "[direct: mongos]" } else { "[mongos]" }.to_owned(),
        Topology::Replica { name, role } if direct => format!("{name} [direct: {role}]"),
        Topology::Replica { name, role } => format!("{name} [{}]", if role == "other" { "secondary" } else { role }),
        Topology::Standalone => String::new(),
    }
}

fn custom_prompt(ctx: &Ctx<'_>) -> Result<Option<String>> {
    let Some(descriptor) = own_named_property(&ctx.globals(), "prompt")? else { return Ok(None) };
    let mut value = descriptor.value;
    if let Some(function) = value.as_function() {
        value = completion_value(function.call(())?)?;
        if let Some(promise) = value.as_promise() {
            value = crate::scheduler::settle(ctx, promise).map_err(|error| ctx.throw(error))?;
        }
    }
    value.as_string().map(rquickjs::String::to_string).transpose()
}

pub(crate) fn prompt(ctx: &Ctx<'_>) -> String {
    if let Some(custom) = if_ok(ctx, custom_prompt(ctx)).flatten() {
        return custom;
    }
    let Some(db) = crate::active::database(ctx) else { return "> ".to_owned() };
    let mongo = db.mongo();
    let uri = mongo.uri();
    let is_atlas = regex!(r"\.mongodb(-dev|-qa|-stage)?\.net(:[0-9]+)?([,/?]|$)").is_match(&uri);
    if is_atlas && regex!(r"(?i)^mongodb(\+srv)?://([^@/]*@)?atlas-stream-").is_match(&uri) {
        return "AtlasStreamProcessing> ".to_owned();
    }
    let host = if is_atlas {
        "Atlas"
    } else if state::<Active>(ctx).enterprise.get() {
        "Enterprise"
    } else {
        ""
    };
    let mut parts = vec![host.to_owned(), topology(mongo.client(), &uri), db.name()];
    parts.retain(|part| !part.is_empty());
    format!("{}> ", parts.join(" "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{engine::Engine, handles::Mongo};

    #[test]
    fn the_prompt_shows_the_database_before_the_topology_is_known() {
        Engine::new().unwrap().context().with(|ctx| {
            let db = Mongo::sample(&ctx).unwrap().database("sample").unwrap();
            crate::active::set_database(&ctx, db).unwrap();
            assert_eq!(prompt(&ctx), "sample> ");
        });
    }
}
