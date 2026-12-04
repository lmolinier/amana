//! A plugin, as a real program, on a real node.

#![cfg(unix)]

use std::{
    os::unix::fs::PermissionsExt,
    path::Path,
    sync::Arc,
    time::{Duration, Instant},
};

use amana_node::{KdfParams, Node};
use amana_plugins::{parse, ExternalPlugin};

fn node() -> (Arc<Node>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let (node, _) = Node::init(
        dir.path(),
        "correct horse battery",
        KdfParams::INSECURE_FAST,
    )
    .unwrap();
    let node = Arc::new(node);
    node.create_space("docs").unwrap();
    node.create_space("other").unwrap();
    (node, dir)
}

fn script(dir: &Path, body: &str) -> std::path::PathBuf {
    let path = dir.join("plugin.sh");
    std::fs::write(&path, format!("#!/bin/sh\nread -r hello\n{body}")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

fn start(node: &Arc<Node>, scratch: &Path, program: &Path, extra: &str) {
    let toml = format!(
        "[[plugin]]\nname = \"test\"\ncommand = [\"{}\"]\nspaces = [\"docs\"]\n{extra}",
        program.display()
    );
    let spec = parse(&toml).unwrap().remove(0);
    node.start_hooks(vec![ExternalPlugin::hook(spec, scratch)])
        .unwrap();
}

fn read(node: &Node, space: &str, path: &str) -> Option<String> {
    let mut out = Vec::new();
    node.read_file(space, path, &mut out).ok()?;
    Some(String::from_utf8_lossy(&out).into_owned())
}

fn wait_for(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(30);
    while Instant::now() < deadline {
        if done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("timeout: {what}");
}

/// Answers each batch by writing it, as a file, into the space.
const REPORTER: &str = r#"
while IFS= read -r line; do
  case "$line" in
    *'"batch"'*)
      id=$(printf '%s' "$line" | sed 's/.*"batch":\([0-9]*\).*/\1/')
      printf '%s' "$line" > out.txt
      printf '{"op":"write","space":"docs","path":"reports/last.txt","from":"%s/out.txt","req":1}\n' "$PWD"
      read -r reply
      printf '{"op":"done","id":%s}\n' "$id"
      ;;
  esac
done
"#;

#[test]
fn a_plugin_is_told_what_changed_and_writes_back_without_hearing_its_own_echo() {
    let (node, dir) = node();
    let program = script(dir.path(), REPORTER);
    start(
        &node,
        &dir.path().join("scratch"),
        &program,
        "events = [\"added\"]\n",
    );

    node.add_file("docs", "a.txt", &b"hello"[..]).unwrap();
    wait_for("the plugin's report", || {
        read(&node, "docs", "reports/last.txt").is_some_and(|r| r.contains("\"path\":\"a.txt\""))
    });

    // Its own write came back as an event and was not told to it: the report did not change.
    std::thread::sleep(Duration::from_millis(1500));
    let report = read(&node, "docs", "reports/last.txt").unwrap();
    assert!(report.contains("\"event\":\"added\""), "{report}");
    assert!(!report.contains("reports/last.txt"), "{report}");

    // A space that is not the plugin's is none of its business.
    node.add_file("other", "private.txt", &b"secret"[..])
        .unwrap();
    std::thread::sleep(Duration::from_millis(1500));
    let report = read(&node, "docs", "reports/last.txt").unwrap();
    assert!(!report.contains("private.txt"), "{report}");
}

#[test]
fn a_plugin_cannot_leave_its_spaces_or_its_scratch_directory() {
    let (node, dir) = node();
    let program = script(
        dir.path(),
        r#"
while IFS= read -r line; do
  case "$line" in
    *'"batch"'*)
      id=$(printf '%s' "$line" | sed 's/.*"batch":\([0-9]*\).*/\1/')
      printf '{"op":"write","space":"docs","path":"stolen.txt","from":"/etc/hosts","req":1}\n'
      read -r first
      printf '{"op":"list","space":"other","path":"","req":2}\n'
      read -r second
      printf '%s\n%s\n' "$first" "$second" > out.txt
      printf '{"op":"write","space":"docs","path":"replies.txt","from":"%s/out.txt","req":3}\n' "$PWD"
      read -r third
      printf '{"op":"done","id":%s}\n' "$id"
      ;;
  esac
done
"#,
    );
    start(&node, &dir.path().join("scratch"), &program, "");
    node.add_file("docs", "a.txt", &b"x"[..]).unwrap();
    wait_for("the replies", || {
        read(&node, "docs", "replies.txt").is_some()
    });

    let replies = read(&node, "docs", "replies.txt").unwrap();
    assert!(replies.contains("scratch directory"), "{replies}");
    assert!(replies.contains("not one of this plugin's"), "{replies}");
    assert!(read(&node, "docs", "stolen.txt").is_none());
}

#[test]
fn a_plugin_can_list_and_read() {
    let (node, dir) = node();
    node.add_file("docs", "note.txt", &b"the content"[..])
        .unwrap();
    let program = script(
        dir.path(),
        r#"
while IFS= read -r line; do
  case "$line" in
    *'"batch"'*)
      id=$(printf '%s' "$line" | sed 's/.*"batch":\([0-9]*\).*/\1/')
      printf '{"op":"read","space":"docs","path":"note.txt","req":1}\n'
      read -r reply
      file=$(printf '%s' "$reply" | sed 's/.*"file":"\([^"]*\)".*/\1/')
      { printf 'size=%s;' "$(wc -c < "$file" | tr -d ' ')"; cat "$file"; } > out.txt
      printf '{"op":"write","space":"docs","path":"copy.txt","from":"%s/out.txt","req":2}\n' "$PWD"
      read -r reply
      printf '{"op":"done","id":%s}\n' "$id"
      ;;
  esac
done
"#,
    );
    start(
        &node,
        &dir.path().join("scratch"),
        &program,
        "events = [\"changed\"]\n",
    );
    // The node just started the hooks: the plugin is told to look at everything.
    wait_for("the copy", || read(&node, "docs", "copy.txt").is_some());
    assert_eq!(
        read(&node, "docs", "copy.txt").unwrap(),
        "size=11;the content"
    );
}

/// Remembers, in a file of the space, every batch it was told about.
const REMEMBER: &str = r#"
all=""
asked=""
while IFS= read -r line; do
  case "$line" in
    *'"batch"'*)
      id=$(printf '%s' "$line" | sed 's/.*"batch":\([0-9]*\).*/\1/')
      if [ -n "$ASK" ] && [ -z "$asked" ]; then
        asked=1
        printf '{"op":"replay","space":"docs","req":7}\n'
        read -r reply
        all="$all$reply"
      fi
      all="$all$line"
      printf '%s' "$all" > out.txt
      printf '{"op":"write","space":"docs","path":"seen.txt","from":"%s/out.txt","req":1}\n' "$PWD"
      read -r reply
      printf '{"op":"done","id":%s}\n' "$id"
      ;;
  esac
done
"#;

fn history(node: &Node) {
    node.add_file("docs", "a.txt", &b"a"[..]).unwrap();
    node.add_file("docs", "sub/deeper/b.txt", &b"b"[..])
        .unwrap();
    // The daemon's own folders are none of a plugin's business.
    node.add_file("docs", ".thumbnails/x.jpg", &b"t"[..])
        .unwrap();
}

#[test]
fn a_plugin_can_ask_to_be_told_about_the_files_that_already_exist() {
    let (node, dir) = node();
    history(&node);
    let program = script(dir.path(), &format!("ASK=1\n{REMEMBER}"));
    // Only `added` events: the plugin gets nothing by itself, so it starts when asked.
    start(
        &node,
        &dir.path().join("scratch"),
        &program,
        "events = [\"changed\", \"added\"]\n",
    );
    wait_for("the history", || {
        read(&node, "docs", "seen.txt")
            .is_some_and(|s| s.contains("\"path\":\"a.txt\"") && s.contains("sub/deeper/b.txt"))
    });
    let seen = read(&node, "docs", "seen.txt").unwrap();
    assert!(seen.contains("\"files\":2"), "{seen}");
    assert!(!seen.contains(".thumbnails"), "{seen}");
}

#[test]
fn a_plugin_declared_with_replay_is_told_the_past_once() {
    let (node, dir) = node();
    history(&node);
    let program = script(dir.path(), REMEMBER);
    let scratch = dir.path().join("scratch");
    // It listens to `added` only, and nothing is added: the past is what starts it.
    start(
        &node,
        &scratch,
        &program,
        "events = [\"added\"]\nreplay = true\n",
    );
    wait_for("the history", || {
        read(&node, "docs", "seen.txt")
            .is_some_and(|s| s.contains("\"path\":\"a.txt\"") && s.contains("sub/deeper/b.txt"))
    });
    assert!(!read(&node, "docs", "seen.txt")
        .unwrap()
        .contains(".thumbnails"));
    let marker = node.dir().join("state").join("plugin-replay-test");
    wait_for("the marker", || marker.exists());

    // Started again, it is not told again.
    node.remove("docs", "seen.txt").unwrap();
    start(
        &node,
        &scratch,
        &program,
        "events = [\"added\"]\nreplay = true\n",
    );
    std::thread::sleep(Duration::from_millis(2500));
    assert!(read(&node, "docs", "seen.txt").is_none());
}

/// Deletes the file named `trash.txt` of its space when it is told about it, then reports.
const REMOVER: &str = r#"
while IFS= read -r line; do
  case "$line" in
    *'"batch"'*)
      id=$(printf '%s' "$line" | sed 's/.*"batch":\([0-9]*\).*/\1/')
      case "$line" in
        *trash.txt*)
          printf '{"op":"remove","space":"docs","path":"trash.txt","req":1}\n'
          read -r reply
          printf '{"op":"remove","space":"other","path":"private.txt","req":2}\n'
          read -r refused
          printf '%s' "$reply $refused" > out.txt
          printf '{"op":"write","space":"docs","path":"answers.txt","from":"%s/out.txt","req":3}\n' "$PWD"
          read -r reply
          ;;
      esac
      printf '{"op":"done","id":%s}\n' "$id"
      ;;
  esac
done
"#;

#[test]
fn a_plugin_can_remove_files_of_its_own_spaces_only() {
    let (node, dir) = node();
    node.add_file("other", "private.txt", &b"secret"[..])
        .unwrap();
    let program = script(dir.path(), REMOVER);
    start(
        &node,
        &dir.path().join("scratch"),
        &program,
        "events = [\"added\"]\n",
    );
    node.add_file("docs", "trash.txt", &b"junk"[..]).unwrap();
    wait_for("the removal and the answers", || {
        read(&node, "docs", "answers.txt").is_some()
    });
    assert!(read(&node, "docs", "trash.txt").is_none(), "removed");
    assert!(
        read(&node, "other", "private.txt").is_some(),
        "another space is out of reach"
    );
    let answers = read(&node, "docs", "answers.txt").unwrap();
    assert!(
        answers.contains("\"error\""),
        "the second was refused: {answers}"
    );
}
