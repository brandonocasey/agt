//! One numbered reply of the fake gh, glab and tea that `test/fixtures/fake-steps.sh` replays.

pub struct Step {
    pub includes: String,
    pub stdout: Option<String>,
    pub stderr: Option<String>,
    pub code: i32,
    pub delay: Option<f64>,
}

pub fn step(includes: &str, stdout: &str) -> Step {
    Step {
        includes: includes.to_owned(),
        stdout: Some(stdout.to_owned()),
        stderr: None,
        code: 0,
        delay: None,
    }
}
