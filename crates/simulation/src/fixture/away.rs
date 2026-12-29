use super::*;
use std::os::unix::fs::PermissionsExt;

const SSH: &str = r#"#!/bin/sh
[ "$1 $3" = "-F sandbox" ] && [ $# = 4 ] || exit 99
export SSH_ORIGINAL_COMMAND="$4"
[ ! -e "$HOME/cut" ] || exec sh "$HOME/door" </dev/null
exec sh "$HOME/door""#;
const SUDO: &str = r#"#!/bin/sh
[ "$1 $2" = "-n /usr/local/sbin/copy" ] || exit 98
shift 2
printf '%s\0' "$@"
cat
exit "$(cat "$HOME/code")""#;

pub(super) fn replay() -> Result<()> {
    let dir = tempdir()?;
    let home = dir.path();
    let tools = [
        ("away", include_str!("../../../../vm/away")),
        ("door", include_str!("../../../../vm/door")),
        ("ssh", SSH),
        ("sudo", SUDO),
    ];
    for (name, text) in tools {
        fs::write(home.join(name), text)?;
        fs::set_permissions(home.join(name), fs::Permissions::from_mode(0o755))?;
    }
    let path = format!("{}:{}", home.display(), std::env::var("PATH")?);
    let said = [
        "check",
        "",
        "two words  ",
        "'\"$HOME\" `id` \\ *",
        "-n",
        "line\n\n",
        "é",
        "$(exit 3)",
    ];
    let input = [0, 255, 10];
    let expected = [
        said.map(|word| format!("{word}\0")).concat().as_bytes(),
        &input,
    ]
    .concat();
    let send = |code: i32| {
        fs::write(home.join("code"), code.to_string())?;
        let mut away = Command::new(home.join("away"));
        let away = away.args(said).env("HOME", home).env("PATH", &path);
        process::ended(away, input.to_vec(), [1024, 0], 60)
    };
    for (code, shown) in [(0, 0), (1, 1), (75, 75), (255, 254)] {
        let ran = send(code)?;
        assert_eq!(ran.head, expected, "other words arrive");
        assert_eq!(ran.code, shown, "a command looks like a broken line");
    }
    fs::write(home.join("cut"), "")?;
    let ran = send(0)?;
    assert_eq!((ran.size, ran.code), (0, 255), "runs what arrived in part");
    Ok(())
}
