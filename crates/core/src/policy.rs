pub fn clean_suite(differential: bool, mut codes: impl Iterator<Item = i32>) -> bool {
    !differential && codes.next() == Some(0) && codes.all(|code| code == 0)
}
