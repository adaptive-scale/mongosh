//! The collections that the server needs next to one with queryable encryption.

use rquickjs::{Array, Error, Object, Result, Value};

use crate::{
    command::{apply_default_write_concern, hello, run_on, Options, Target},
    convert::Conv,
    errors::{self, ErrorClass},
    handles::Database,
    js::{call, nullish, object, property, thrown_value, truthy},
};

/// The first wire version with queryable encryption, of MongoDB 7.0.
const MINIMUM_WIRE_VERSION: f64 = 21.0;

fn run<'js>(db: &Database<'js>, command: Object<'js>) -> Result<Value<'js>> {
    apply_default_write_concern(db, &command)?;
    run_on(db, command.into_value(), Options::default(), Target::Database)
}

/// The encrypted fields that the options of the connection list for a collection.
fn configured<'js>(db: &Database<'js>, name: &str) -> Result<Option<Value<'js>>> {
    let Some(encryption) = db.mongo().encryption().filter(|encryption| !encryption.options.explicit_only) else {
        return Ok(None);
    };
    let map = encryption.options.encrypted_fields_map.as_ref();
    let fields = map.and_then(|map| map.get(format!("{}.{name}", db.name())));
    fields.map(|fields| Conv::new(db.ctx())?.to_js(fields)).transpose()
}

/// The encrypted fields in the options of an existing collection.
fn stored<'js>(db: &Database<'js>, name: &str) -> Result<Value<'js>> {
    let infos: Array = call(db, "getCollectionInfos", (object!(db.ctx(); "name" => name),))?;
    property(&property(&infos.get(0)?, "options")?, "encryptedFields")
}

fn names(fields: &Value<'_>, collection: &str) -> Result<[String; 2]> {
    let name = |field: &str, suffix: &str| -> Result<String> {
        let given: Value = property(fields, field)?;
        given.as_string().map_or_else(|| Ok(format!("enxcol_.{collection}.{suffix}")), rquickjs::String::to_string)
    };
    Ok([name("escCollection", "esc")?, name("ecocCollection", "ecoc")?])
}

/// Run a `create` command, together with what queryable encryption needs.
pub(crate) fn create_collection<'js>(db: &Database<'js>, name: &str, command: Object<'js>) -> Result<()> {
    let ctx = db.ctx();
    let mut fields: Value = command.get("encryptedFields")?;
    if nullish(&fields) {
        if let Some(configured) = configured(db, name)? {
            command.set("encryptedFields", configured.clone())?;
            fields = configured;
        }
    }
    let encrypted = truthy(&fields)?;
    if encrypted {
        let version: Value = hello(&db.mongo())?.get("maxWireVersion")?;
        if version.as_number().is_some_and(|version| version < MINIMUM_WIRE_VERSION) {
            return Err(errors::thrown(ctx, ErrorClass::MongoCompatibilityError, "Driver support of Queryable Encryption is incompatible with server. Upgrade server to use Queryable Encryption. The minimum server version required is 7.0"));
        }
        for state in names(&fields, name)? {
            let index = object!(ctx; "key" => object!(ctx; "_id" => 1), "unique" => true);
            run(db, object!(ctx; "create" => state, "clusteredIndex" => index))?;
        }
    }
    run(db, command)?;
    if encrypted {
        let index = object!(ctx; "key" => object!(ctx; "__safeContent__" => 1), "name" => "__safeContent___1");
        let indexes = Array::new(ctx.clone())?;
        indexes.set(0, index)?;
        run(db, object!(ctx; "createIndexes" => name, "indexes" => indexes))?;
    }
    Ok(())
}

/// Drop the state of a collection with queryable encryption before the collection itself.
pub(crate) fn drop_state_collections<'js>(db: &Database<'js>, name: &str, options: &Value<'js>) -> Result<()> {
    let ctx = db.ctx();
    let mut fields: Value = property(options, "encryptedFields")?;
    if nullish(&fields) {
        fields = match configured(db, name)? {
            Some(configured) => configured,
            // The server knows them on every connection. If it cannot tell, only drop the collection.
            None => match stored(db, name) {
                Err(Error::Exception) => {
                    drop(ctx.catch());
                    return Ok(());
                }
                stored => stored?,
            },
        };
    }
    if !truthy(&fields)? {
        return Ok(());
    }
    for state in names(&fields, name)? {
        match run(db, object!(ctx; "drop" => state)) {
            Err(Error::Exception) => {
                let error = thrown_value(ctx, Error::Exception);
                if !errors::has_code_name(&error, "NamespaceNotFound")? {
                    return Err(ctx.throw(error));
                }
            }
            result => drop(result?),
        }
    }
    Ok(())
}
