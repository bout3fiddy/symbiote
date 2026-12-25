pub fn clean_suite(differential: bool, mut codes: impl Iterator<Item = i32>) -> bool {
    if differential || codes.next() != Some(0) {
        return false;
    }
    codes.all(|code| code == 0)
}
