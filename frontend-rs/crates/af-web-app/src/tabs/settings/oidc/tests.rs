use super::*;

#[test]
fn redirect_rule_matches_the_server() {
    for accepted in [
        "https://app.example.com/callback",
        "https://app.example.com:8006",
        "  https://app.example.com/cb?next=1  ",
        "http://localhost:3000/cb",
        "http://LOCALHOST/cb",
        "http://127.0.0.1/cb",
        "http://[::1]:8080/cb",
    ] {
        assert_eq!(redirect_problem(accepted), None, "{accepted}");
    }
    for (refused, problem) in [
        ("app.example.com/cb", RedirectProblem::NotAUrl),
        ("/relative", RedirectProblem::NotAUrl),
        ("app.immich:///oauth-callback", RedirectProblem::Scheme),
        ("ftp://app.example.com/cb", RedirectProblem::Scheme),
        ("https://", RedirectProblem::NotAUrl),
        (
            "https://user@app.example.com/cb",
            RedirectProblem::Credentials,
        ),
        (
            "https://:pw@app.example.com/cb",
            RedirectProblem::Credentials,
        ),
        ("https://app.example.com/cb#frag", RedirectProblem::Fragment),
        ("http://app.example.com/cb", RedirectProblem::InsecureHttp),
        ("http://192.168.1.10/cb", RedirectProblem::InsecureHttp),
        ("http://127.0.0.2/cb", RedirectProblem::InsecureHttp),
        (
            "https://app.example.com/accounts/oidc/<provider-id>/login/callback/",
            RedirectProblem::Placeholder,
        ),
    ] {
        assert_eq!(redirect_problem(refused), Some(problem), "{refused}");
    }
}
