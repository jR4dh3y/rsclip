use anyhow::{Result, bail};
use rsclip_core::cli::{parse_list_entries_args, print_entries};
use rsclip_core::{Database, RsclipPaths};

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum UiCommand {
    Show,
    Toggle,
    Preload,
    QuitUi,
    List(Vec<String>),
    Help,
}

pub(crate) fn parse_args(args: &[String]) -> Result<UiCommand> {
    match args.first().map(String::as_str) {
        None | Some("show") => Ok(UiCommand::Show),
        Some("toggle") => Ok(UiCommand::Toggle),
        Some("preload") => Ok(UiCommand::Preload),
        Some("quit-ui") => Ok(UiCommand::QuitUi),
        Some("list") => Ok(UiCommand::List(args[1..].to_vec())),
        Some("help" | "--help" | "-h") => Ok(UiCommand::Help),
        Some(cmd) => bail!("unknown command: {cmd}"),
    }
}

pub(crate) fn print_help() {
    println!(
        r#"rsclip

Commands:
  rsclip                  Show the resident clipboard UI
  rsclip show             Show the resident clipboard UI
  rsclip toggle           Toggle the resident clipboard UI
  rsclip preload          Start and warm the resident UI without showing it
  rsclip quit-ui          Quit the resident UI process
  rsclip list [options]   List clipboard history

List options:
  --json                  Print JSON
  --query <query>         Filter by query
  --filter <filter>       all, code, text, images, files, links, colors, pinned
  --sort <sort>           default, recent/newest, oldest, type, most-used
  --limit <limit>         Maximum entries to print
"#
    );
}

pub(crate) fn cmd_list(args: &[String]) -> Result<()> {
    let a = parse_list_entries_args(args);
    let db = Database::open(&RsclipPaths::discover()?.db_path)?;
    print_entries(
        &db.list_entries(a.query, a.filter, a.sort, a.limit)?,
        a.json,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_all_commands_and_rejects_unknown() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        assert_eq!(parse_args(&[]).unwrap(), UiCommand::Show);
        assert_eq!(parse_args(&s(&["show"])).unwrap(), UiCommand::Show);
        assert_eq!(parse_args(&s(&["toggle"])).unwrap(), UiCommand::Toggle);
        assert_eq!(parse_args(&s(&["preload"])).unwrap(), UiCommand::Preload);
        assert_eq!(parse_args(&s(&["quit-ui"])).unwrap(), UiCommand::QuitUi);
        assert_eq!(
            parse_args(&s(&["list", "--json"])).unwrap(),
            UiCommand::List(s(&["--json"]))
        );
        for h in ["help", "--help", "-h"] {
            assert_eq!(parse_args(&s(&[h])).unwrap(), UiCommand::Help);
        }
        assert!(parse_args(&s(&["missing"])).is_err());
    }
}
