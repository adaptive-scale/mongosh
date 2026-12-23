//! `internalBinding('url')`: Node's `URL` class over the `url` crate.

use rquickjs::{function::Opt, Ctx, IntoJs, Object, Result, String as JsString, Value};
use url::{quirks, Position, Url};

use super::functions;
use crate::{
    js::{number::to_index, text::display_text},
    node::bytes,
};

/// Marks a missing port, query or fragment, as in Node's URL parser.
const OMITTED: u32 = u32::MAX;

fn scheme_type(scheme: &str) -> u32 {
    match scheme {
        "http" => 0,
        "https" => 2,
        "ws" => 3,
        "ftp" => 4,
        "wss" => 5,
        "file" => 6,
        _ => 1,
    }
}

/// Where each part of the URL is in its text. A serialized URL is ASCII, so
/// these are also positions in the JavaScript string.
fn components(url: &Url) -> [u32; 9] {
    let at = |position: Position| to_index(url[..position].len());
    let protocol_end = at(Position::AfterScheme) + 1;
    let (username_end, host_start, host_end) = if url.has_authority() {
        let credentials = !url.username().is_empty() || url.password().is_some();
        let host = at(Position::BeforeHost);
        // The host starts at the "@" when there are credentials.
        (at(Position::AfterUsername), if credentials { host - 1 } else { host }, at(Position::AfterHost))
    } else {
        (protocol_end, protocol_end, protocol_end)
    };
    [
        protocol_end,
        username_end,
        host_start,
        host_end,
        url.port().map_or(OMITTED, u32::from),
        at(Position::BeforePath),
        url.query().map_or(OMITTED, |_| at(Position::BeforeQuery) - 1),
        url.fragment().map_or(OMITTED, |_| at(Position::BeforeFragment) - 1),
        scheme_type(url.scheme()),
    ]
}

/// Store the components where the JavaScript side reads them and return the text.
fn publish(output: &Value<'_>, url: Url) -> Result<String> {
    let components = components(&url);
    bytes::write_numbers(output, components.map(u32::to_ne_bytes))?;
    Ok(url.into())
}

fn parse_with_base(input: &JsString<'_>, base: Option<JsString<'_>>) -> Result<Option<Url>> {
    let input = display_text(input)?;
    let Some(base) = base else { return Ok(Url::parse(&input).ok()) };
    Ok(Url::parse(&display_text(&base)?).and_then(|base| base.join(&input)).ok())
}

fn parse<'js>(output: Value<'js>, input: JsString<'js>, base: Opt<Option<JsString<'js>>>) -> Result<Option<String>> {
    parse_with_base(&input, base.0.flatten())?.map(|url| publish(&output, url)).transpose()
}

fn update<'js>(output: Value<'js>, href: String, action: i32, value: JsString<'js>) -> Result<Option<String>> {
    let Ok(mut url) = Url::parse(&href) else { return Ok(None) };
    let value = &display_text(&value)?;
    // A setter ignores a value that it cannot use.
    let _ = match action {
        0 => quirks::set_protocol(&mut url, value),
        1 => quirks::set_host(&mut url, value),
        2 => quirks::set_hostname(&mut url, value),
        3 => quirks::set_port(&mut url, value),
        4 => quirks::set_username(&mut url, value),
        5 => quirks::set_password(&mut url, value),
        6 => {
            quirks::set_pathname(&mut url, value);
            Ok(())
        }
        7 => {
            quirks::set_search(&mut url, value);
            Ok(())
        }
        8 => {
            quirks::set_hash(&mut url, value);
            Ok(())
        }
        _ => match Url::parse(value) {
            Ok(replacement) => {
                url = replacement;
                Ok(())
            }
            Err(_) => return Ok(None),
        },
    };
    publish(&output, url).map(Some)
}

fn path_to_file_url<'js>(
    output: Value<'js>,
    path: JsString<'js>,
    windows: bool,
    host: Opt<Option<String>>,
) -> Result<Option<String>> {
    let path = display_text(&path)?;
    let mut escaped = String::with_capacity(path.len());
    for character in path.chars() {
        match character {
            '%' => escaped.push_str("%25"),
            '\\' if !windows => escaped.push_str("%5C"),
            '\n' => escaped.push_str("%0A"),
            '\r' => escaped.push_str("%0D"),
            '\t' => escaped.push_str("%09"),
            '?' => escaped.push_str("%3F"),
            '#' => escaped.push_str("%23"),
            _ => escaped.push(character),
        }
    }
    let Ok(mut url) = Url::parse("file://") else { return Ok(None) };
    url.set_path(&escaped);
    if let Some(host) = host.0.flatten() {
        if url.set_host(Some(&host)).is_err() {
            return Ok(None);
        }
    }
    publish(&output, url).map(Some)
}

fn unicode_host(url: &Url) -> Option<String> {
    url.host_str().map(|host| idna::domain_to_unicode(host).0)
}

/// Apply the options of `url.format(URL, options)`.
fn format(href: String, fragment: bool, unicode: bool, search: bool, auth: bool) -> String {
    let Ok(mut url) = Url::parse(&href) else { return href };
    if !fragment {
        url.set_fragment(None);
    }
    if !search {
        url.set_query(None);
    }
    if !auth {
        let _ = url.set_username("");
        let _ = url.set_password(None);
    }
    match unicode_host(&url).filter(|_| unicode) {
        Some(host) => format!("{}{host}{}", &url[..Position::BeforeHost], &url[Position::AfterHost..]),
        None => url.into(),
    }
}

/// Parse a host name with the rules for special URLs.
fn domain(input: &JsString<'_>) -> Result<Option<Url>> {
    let input = display_text(input)?;
    let Ok(mut url) = Url::parse("ws://x") else { return Ok(None) };
    Ok(quirks::set_hostname(&mut url, &input).is_ok().then_some(url))
}

pub(super) fn url<'js>(ctx: &Ctx<'js>, binding: &Object<'js>) -> Result<()> {
    functions!(ctx, binding;
        "parse" => parse;
        "update" => update;
        "pathToFileURL" => path_to_file_url;
        "canParse" => |input: JsString<'js>, base: Opt<Option<JsString<'js>>>| {
            parse_with_base(&input, base.0.flatten()).map(|url| url.is_some())
        };
        "format" => format;
        "getOrigin" => |href: String| Url::parse(&href).map_or_default(|url| url.origin().ascii_serialization());
        "domainToASCII" => |input: JsString<'js>| {
            Ok::<_, rquickjs::Error>(domain(&input)?.and_then(|url| url.host_str().map(str::to_owned)).unwrap_or_default())
        };
        "domainToUnicode" => |input: JsString<'js>| {
            Ok::<_, rquickjs::Error>(domain(&input)?.and_then(|url| unicode_host(&url)).unwrap_or_default())
        };
    );
    Ok(())
}

/// `encoding_binding.toASCII` and `toUnicode`, used by the legacy `url.parse()`.
pub(super) fn to_ascii(ctx: Ctx<'_>, input: String) -> Result<Value<'_>> {
    // Names that are plain ASCII already are accepted as they are.
    let lenient = |_| if input.is_ascii() { input.to_ascii_lowercase() } else { String::new() };
    idna::domain_to_ascii(&input).unwrap_or_else(lenient).into_js(&ctx)
}

pub(super) fn to_unicode(input: String) -> String {
    idna::domain_to_unicode(&input).0
}
