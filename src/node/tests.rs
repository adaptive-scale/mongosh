use rquickjs::Value;

use crate::{engine::Engine, js::thrown_value, scheduler::ScriptTasks, shell::evaluate::eval_user};

fn describe(thrown: &Value<'_>) -> String {
    thrown.as_exception().map_or_else(|| format!("{thrown:?}"), ToString::to_string)
}

/// Run a script with `dir`, a new directory that holds `files`, until it has
/// nothing left to do. Returns the lines that it passed to `log`.
#[track_caller]
fn run(files: &[(&str, &str)], script: &str) -> String {
    let directory = std::env::temp_dir().join(format!("mongo-sh-node-{:x}", rand_id()));
    for (name, content) in files {
        let path = directory.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }
    std::fs::create_dir_all(&directory).unwrap();
    let engine = Engine::new().unwrap();
    let output = engine.context().with(|ctx| {
        ctx.globals().set("dir", directory.to_string_lossy().into_owned()).unwrap();
        ctx.eval::<(), _>("var lines = []; var log = (...values) => void lines.push(values.join(' '))").unwrap();
        let tasks = ScriptTasks::begin(&ctx).unwrap();
        if let Err(error) = eval_user(&ctx, script, "<node test>") {
            panic!("{}", describe(&error));
        }
        assert!(tasks.finish().is_ok(), "the script left an error behind");
        ctx.eval::<String, _>("lines.join('\\n').replaceAll(dir, '.')").unwrap()
    });
    std::fs::remove_dir_all(&directory).unwrap();
    output
}

fn rand_id() -> u128 {
    let mut id = [0; 16];
    ring::rand::SecureRandom::fill(&ring::rand::SystemRandom::new(), &mut id).unwrap();
    u128::from_ne_bytes(id)
}

#[test]
fn builtin_modules_load() {
    let engine = Engine::new().unwrap();
    engine.context().with(|ctx| {
        let mut failures = Vec::new();
        for id in super::PUBLIC_MODULES {
            if let Err(error) = super::builtin::<Value>(&ctx, id) {
                failures.push(format!("{id}: {}", describe(&thrown_value(&ctx, error))));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    });
}

/// An import reads every property, so it also loads what a module loads late.
#[test]
fn builtin_modules_can_be_imported() {
    let script = format!(
        "for (const id of {:?}) import(id).then(m => m.default ?? log(id, 'is empty'), e => log(id, e.message))",
        super::PUBLIC_MODULES
    );
    assert_eq!(run(&[], &script), "");
}

#[test]
fn unavailable_modules_name_themselves() {
    let output = run(
        &[],
        "for (const id of ['http', 'node:worker_threads']) try { require(id) } catch (e) { log(e.code, e.message) }",
    );
    assert_eq!(
        output,
        "ERR_UNSUPPORTED_BUILTIN_MODULE The Node.js module 'http' is not available in mongo-sh\n\
         ERR_UNSUPPORTED_BUILTIN_MODULE The Node.js module 'worker_threads' is not available in mongo-sh"
    );
}

#[test]
fn broken_packages_report_the_error_of_node() {
    let files = [
        ("node_modules/target/package.json", r#"{"exports": "../outside.js"}"#),
        ("node_modules/config/package.json", "{"),
        ("node_modules/closed/package.json", r#"{"exports": {"./a": "./a.js"}}"#),
        ("index.js", ""),
    ];
    let output = run(
        &files,
        "const r = require('module').createRequire(dir + '/index.js');
         for (const id of ['target', 'config', 'closed', 'closed/b', '#x', 'none']) try { r(id) } catch (e) { log(id, e.code) }",
    );
    assert_eq!(
        output,
        "target ERR_INVALID_PACKAGE_TARGET\nconfig ERR_INVALID_PACKAGE_CONFIG\nclosed ERR_PACKAGE_PATH_NOT_EXPORTED\n\
         closed/b ERR_PACKAGE_PATH_NOT_EXPORTED\n#x MODULE_NOT_FOUND\nnone MODULE_NOT_FOUND"
    );
}

#[test]
fn a_module_that_throws_is_loaded_again() {
    let files = [("bad.js", "globalThis.count = (globalThis.count ?? 0) + 1; if (count < 2) throw new Error('first'); module.exports = count")];
    let script = "for (let i = 0; i < 3; i++) try { log(require(dir + '/bad.js')) } catch (e) { log(e.message) }";
    assert_eq!(run(&files, script), "first\n2\n2");
}

#[test]
fn es_modules_load_in_cycles_and_only_once() {
    let files = [
        ("a.mjs", "import { b } from './b.mjs'; export const a = () => 'a' + b(); log('a ran');"),
        ("b.mjs", "import { a } from './a.mjs'; export const b = () => 'b' + typeof a; log('b ran');"),
        ("c.cjs", "module.exports = require('./a.mjs').a()"),
    ];
    let output = run(&files, "import(dir + '/a.mjs').then(m => { log(m.a()); log(require(dir + '/c.cjs')) })");
    assert_eq!(output, "b ran\na ran\nabfunction\nabfunction");
}

#[test]
fn requiring_an_es_module_that_is_still_loading_is_an_error() {
    let files = [("a.mjs", "import './b.cjs'; export const a = 1"), ("b.cjs", "module.exports = require('./a.mjs')")];
    let script = "try { require(dir + '/a.mjs') } catch (e) { log(e.code) }
        import(dir + '/a.mjs').catch(e => log(e.code)).then(() => log(require('path').sep.length))";
    assert_eq!(run(&files, script), "ERR_REQUIRE_CYCLE_MODULE\nERR_REQUIRE_CYCLE_MODULE\n1");
}

#[test]
fn a_module_can_require_es_modules_while_one_runs() {
    let files = [
        ("a.mjs", "import { createRequire } from 'module'; const r = createRequire(import.meta.url); export const a = r('./b.mjs').b + 1"),
        ("b.mjs", "export const b = 1"),
    ];
    assert_eq!(run(&files, "log(require(dir + '/a.mjs').a); log(require(dir + '/b.mjs').b)"), "2\n1");
}

#[test]
fn imported_files_keep_their_errors() {
    let files =
        [("syntax.mjs", "export const = 1"), ("missing.mjs", "import { x } from './empty.mjs'"), ("empty.mjs", "")];
    let output =
        run(&files, "for (const f of ['syntax', 'missing']) import(`${dir}/${f}.mjs`).catch(e => log(f, e.name))");
    assert_eq!(output, "syntax SyntaxError\nmissing SyntaxError");
}

#[test]
fn file_operations_finish_in_order_and_keep_the_script_running() {
    let output = run(
        &[("f", "text")],
        "(async () => {
            log(await fs.promises.readFile(dir + '/f', 'utf8'));
            await fs.promises.appendFile(dir + '/f', ' more');
            const handle = await fs.promises.open(dir + '/f');
            log((await handle.stat()).size, (await handle.readFile()).toString());
            await handle.close();
            await fs.promises.readFile(dir + '/none').catch(e => log(e.code));
        })(); log('started')",
    );
    assert_eq!(output, "started\ntext\n9 text more\nENOENT");
}

#[test]
fn results_for_a_closed_engine_do_not_reach_another_one() {
    let closed = Engine::new().unwrap();
    closed.context().with(|ctx| {
        eval_user(&ctx, "fs.promises.readFile('Cargo.toml'); crypto.randomBytes(8, () => {})", "<closed>").unwrap();
    });
    closed.collect_garbage();
    drop(closed);
    assert_eq!(run(&[("f", "x")], "fs.readFile(dir + '/f', 'utf8', (e, text) => log(e, text))"), " x");
}

#[test]
#[cfg(unix)]
fn child_processes_stream_large_data_both_ways() {
    let output = run(
        &[],
        "const child = child_process.spawn('cat'); let size = 0;
         child.stdout.on('data', chunk => size += chunk.length);
         child.on('close', (code, signal) => log(code, signal, size));
         child.stdin.end(Buffer.alloc(3 << 20, 'x'));
         log(child_process.execSync('cat', { input: Buffer.alloc(1 << 20), maxBuffer: 1 << 21 }).length);
         try { child_process.execSync('yes', { maxBuffer: 1000 }) } catch (e) { log(e.code) }",
    );
    assert_eq!(output, "1048576\nENOBUFS\n0  3145728");
}

#[test]
#[cfg(unix)]
fn an_unreferenced_child_does_not_keep_the_script_running() {
    let started = std::time::Instant::now();
    run(&[], "const c = child_process.spawn('sleep', ['30'], { stdio: 'ignore' }); c.unref(); globalThis.pid = c.pid");
    assert!(started.elapsed().as_secs() < 25);
}

#[test]
#[cfg(unix)]
fn destroying_a_pipe_stops_its_child() {
    let output = run(
        &[],
        "const c = child_process.spawn('yes'); c.stdout.once('data', () => c.stdout.destroy());
         c.on('exit', (code, signal) => log(code, signal)); c.on('close', () => log('closed'))",
    );
    // `yes` ends with SIGPIPE, or reports the failed write.
    assert!(output.ends_with("\nclosed"), "{output}");
}

#[test]
fn bson_buffers_become_buffers_on_first_use() {
    let output = run(
        &[],
        "const id = UUID('00112233-4455-6677-8899-aabbccddeeff'), before = id.buffer;
         log(before.length, before[1]);
         log(before.toString('hex'), before instanceof Buffer, Buffer.isBuffer(before), before.constructor === Buffer);
         const later = new Binary(Buffer.from('hi')).buffer;
         log(later, Object.getPrototypeOf(later) === Buffer.prototype, 'readInt8' in before, before.subarray(1, 2).toString('hex'))",
    );
    assert_eq!(output, "16 17\n00112233445566778899aabbccddeeff true true true\nhi true true 11");
}

#[test]
fn library_classes_keep_their_source() {
    let output = run(
        &[],
        "log(util.inspect(fs.Dir), util.inspect(url.URL).startsWith('[class URL]'), String(fs.Dir).startsWith('class Dir'))",
    );
    assert_eq!(output, "[class Dir] true true");
}
