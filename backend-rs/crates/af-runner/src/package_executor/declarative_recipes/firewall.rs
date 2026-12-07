use super::*;
use std::collections::HashSet;

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedUfwRule {
    num: usize,
    to_spec: String,
    is_v6: bool,
    action: String,
    direction: String,
    comment: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ParsedIptablesRule {
    line_num: usize,
    spec: String,
    target: String,
    comment: String,
    is_catchall_drop_or_reject: bool,
}

fn validate_port_proto_spec(spec: &str) -> Result<(String, String), PackageExecutorError> {
    let Some((port_str, proto)) = spec.split_once('/') else {
        return Err(PackageExecutorError::Validation(format!(
            "invalid firewall port/proto specification: {:?}",
            spec
        )));
    };
    if proto != "tcp" && proto != "udp" {
        return Err(PackageExecutorError::Validation(format!(
            "unsupported firewall protocol in {:?} (expected tcp or udp)",
            spec
        )));
    }
    let port: u16 = port_str.parse().map_err(|_| {
        PackageExecutorError::Validation(format!("invalid firewall port in {:?}", spec))
    })?;
    if port == 0 || port_str.starts_with('0') {
        return Err(PackageExecutorError::Validation(format!(
            "invalid firewall port in {:?}",
            spec
        )));
    }
    Ok((port.to_string(), proto.to_string()))
}

fn parse_ufw_numbered(stdout: &str) -> Vec<ParsedUfwRule> {
    let mut rules = Vec::new();
    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        let Some(after_bracket) = line.strip_prefix('[') else {
            continue;
        };
        let Some((num_part, rest)) = after_bracket.split_once(']') else {
            continue;
        };
        let Ok(num) = num_part.trim().parse::<usize>() else {
            continue;
        };
        let rest = rest.trim();
        let (rule_part, comment) = match rest.split_once(" #") {
            Some((lhs, rhs)) => (lhs.trim_end(), rhs.trim().to_string()),
            None => (rest, String::new()),
        };
        let is_v6 = rule_part.contains("(v6)");
        let tokens: Vec<&str> = rule_part.split_whitespace().collect();
        let to_spec = tokens.first().copied().unwrap_or("").to_string();
        let mut action = String::new();
        let mut direction = String::new();
        for (i, tok) in tokens.iter().enumerate() {
            if matches!(*tok, "ALLOW" | "DENY" | "REJECT" | "LIMIT") {
                action = (*tok).to_string();
                direction = match tokens.get(i + 1).copied() {
                    Some(dir @ ("IN" | "OUT" | "FWD")) => dir.to_string(),
                    _ => "IN".to_string(),
                };
                break;
            }
        }
        rules.push(ParsedUfwRule {
            num,
            to_spec,
            is_v6,
            action,
            direction,
            comment,
        });
    }
    rules
}

fn split_iptables_tokens(line: &str) -> Vec<String> {
    let mut tokens = Vec::new();
    let mut current = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    let mut has_token = false;

    for ch in line.chars() {
        if escaped {
            current.push(ch);
            escaped = false;
            has_token = true;
            continue;
        }
        if ch == '\\' && !in_single {
            escaped = true;
            has_token = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            has_token = true;
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            has_token = true;
            continue;
        }
        if ch.is_whitespace() && !in_single && !in_double {
            if has_token {
                tokens.push(std::mem::take(&mut current));
                has_token = false;
            }
            continue;
        }
        current.push(ch);
        has_token = true;
    }
    if has_token {
        tokens.push(current);
    }
    tokens
}

fn parse_iptables_input(stdout: &str) -> (String, Vec<ParsedIptablesRule>) {
    let mut policy = String::new();
    let mut rules = Vec::new();
    let mut line_num = 0usize;

    for raw_line in stdout.lines() {
        let line = raw_line.trim();
        if let Some(rest) = line.strip_prefix("-P INPUT ") {
            policy = rest.split_whitespace().next().unwrap_or("").to_string();
            continue;
        }
        if !line.starts_with("-A INPUT ") {
            continue;
        }
        line_num += 1;
        let tokens = split_iptables_tokens(line);
        let mut proto = String::new();
        let mut dport = String::new();
        let mut comment = String::new();
        let mut target = String::new();
        let mut i = 2usize;
        while i < tokens.len() {
            match tokens[i].as_str() {
                "-p" | "--protocol" if i + 1 < tokens.len() => {
                    proto = tokens[i + 1].clone();
                    i += 2;
                }
                "--dport" if i + 1 < tokens.len() => {
                    dport = tokens[i + 1].clone();
                    i += 2;
                }
                "--comment" if i + 1 < tokens.len() => {
                    comment = tokens[i + 1].clone();
                    i += 2;
                }
                "-j" | "--jump" if i + 1 < tokens.len() => {
                    target = tokens[i + 1].clone();
                    i += 2;
                }
                _ => {
                    i += 1;
                }
            }
        }
        let is_catchall_drop_or_reject = match tokens.as_slice() {
            [a, b, c, d]
                if a == "-A" && b == "INPUT" && c == "-j" && (d == "DROP" || d == "REJECT") =>
            {
                true
            }
            [a, b, c, d, e, _]
                if a == "-A"
                    && b == "INPUT"
                    && c == "-j"
                    && (d == "DROP" || d == "REJECT")
                    && e == "--reject-with" =>
            {
                true
            }
            _ => false,
        };
        let spec = if !dport.is_empty() && !proto.is_empty() {
            format!("{}/{}", dport, proto)
        } else {
            String::new()
        };
        rules.push(ParsedIptablesRule {
            line_num,
            spec,
            target,
            comment,
            is_catchall_drop_or_reject,
        });
    }

    (policy, rules)
}

fn write_iptables_rules_atomic(
    target: &Path,
    bytes: &[u8],
    mode: u32,
) -> Result<(), PackageExecutorError> {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};

    let parent = target.parent().ok_or_else(|| {
        PackageExecutorError::Validation(format!(
            "missing parent directory for {}",
            target.display()
        ))
    })?;
    let file_name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("rules");
    let tmp_path = parent.join(format!(
        ".{}.af.{}",
        file_name,
        uuid::Uuid::new_v4().simple()
    ));
    let write_res = (|| -> std::io::Result<()> {
        let mut f = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(&tmp_path)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        fs::set_permissions(&tmp_path, fs::Permissions::from_mode(mode))?;
        fs::rename(&tmp_path, target)?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(PackageExecutorError::Io(err));
    }
    Ok(())
}

impl<R: CommandRunner> DeclarativePackageExecutor<R> {
    async fn persist_iptables_rules(
        &self,
        cancel: &CancellationToken,
    ) -> Result<(), PackageExecutorError> {
        let rules_dir = self.env_cfg.resolve_path("/etc/iptables")?;
        let v4_file = rules_dir.join("rules.v4");
        let v6_file = rules_dir.join("rules.v6");
        let root_bound = self.env_cfg.fs_root.as_deref();
        validate_filesystem_path(&rules_dir, root_bound)?;
        validate_filesystem_path(&v4_file, root_bound)?;
        validate_filesystem_path(&v6_file, root_bound)?;

        if let Ok(out) = self
            .runner
            .run_command("netfilter-persistent", &["save".to_string()], &[], cancel)
            .await
        {
            if out.success() {
                return Ok(());
            }
        }

        let v4_out = self
            .runner
            .run_command("iptables-save", &[], &[], cancel)
            .await
            .map_err(|err| PackageExecutorError::StepFailed {
                step: "sync_firewall_ports".to_string(),
                reason: format!("failed to persist iptables rules: {}", err),
            })?;
        if !v4_out.success() || v4_out.stdout.trim().is_empty() {
            return Err(PackageExecutorError::StepFailed {
                step: "sync_firewall_ports".to_string(),
                reason: format!(
                    "iptables-save failed (exit {}): {}",
                    v4_out.exit_code,
                    v4_out.combined_output()
                ),
            });
        }

        fs::create_dir_all(&rules_dir)?;
        write_iptables_rules_atomic(&v4_file, v4_out.stdout.as_bytes(), 0o640)?;

        if let Ok(v6_out) = self
            .runner
            .run_command("ip6tables-save", &[], &[], cancel)
            .await
        {
            if v6_out.success() && !v6_out.stdout.trim().is_empty() {
                write_iptables_rules_atomic(&v6_file, v6_out.stdout.as_bytes(), 0o640)?;
            }
        }
        Ok(())
    }

    pub(super) async fn execute_sync_firewall_ports(
        &self,
        recipe: &DeclarativePackageRecipe,
        port_templates: &[String],
        vars: &HashMap<String, String>,
        cancel: &CancellationToken,
    ) -> Result<String, PackageExecutorError> {
        let tag = format!("AetherFlow: {}", recipe.package_id);
        let mut desired: Vec<(String, String, String)> = Vec::new();
        let mut desired_set: HashSet<String> = HashSet::new();
        for template in port_templates {
            let rendered = interpolate_template(template, vars);
            let (port, proto) = validate_port_proto_spec(rendered.trim())?;
            let spec = format!("{}/{}", port, proto);
            if desired_set.insert(spec.clone()) {
                desired.push((spec, port, proto));
            }
        }

        // 1. Prefer active UFW (never enable or reset UFW, never change default policies).
        if let Ok(status_out) = self
            .runner
            .run_command("ufw", &["status".to_string()], &[], cancel)
            .await
        {
            if status_out.success() && status_out.stdout.contains("Status: active") {
                let numbered = self
                    .runner
                    .run_command(
                        "ufw",
                        &["status".to_string(), "numbered".to_string()],
                        &[],
                        cancel,
                    )
                    .await?;
                if !numbered.success() {
                    return Err(PackageExecutorError::StepFailed {
                        step: "sync_firewall_ports".to_string(),
                        reason: format!(
                            "ufw status numbered failed: {}",
                            numbered.combined_output()
                        ),
                    });
                }
                let current = parse_ufw_numbered(&numbered.stdout);
                let has_any_v6 = current.iter().any(|r| r.is_v6);
                let mut added = 0usize;
                for (spec, _, _) in &desired {
                    let has_v4 = current.iter().any(|r| {
                        r.comment == tag
                            && r.to_spec == *spec
                            && !r.is_v6
                            && r.action == "ALLOW"
                            && r.direction == "IN"
                    });
                    let has_v6 = current.iter().any(|r| {
                        r.comment == tag
                            && r.to_spec == *spec
                            && r.is_v6
                            && r.action == "ALLOW"
                            && r.direction == "IN"
                    });
                    if !has_v4 || (has_any_v6 && !has_v6) {
                        let out = self
                            .runner
                            .run_command(
                                "ufw",
                                &[
                                    "allow".to_string(),
                                    spec.clone(),
                                    "comment".to_string(),
                                    tag.clone(),
                                ],
                                &[],
                                cancel,
                            )
                            .await?;
                        if !out.success() {
                            return Err(PackageExecutorError::StepFailed {
                                step: "sync_firewall_ports".to_string(),
                                reason: format!(
                                    "ufw allow {} failed: {}",
                                    spec,
                                    out.combined_output()
                                ),
                            });
                        }
                        added += 1;
                    }
                }

                let refreshed = self
                    .runner
                    .run_command(
                        "ufw",
                        &["status".to_string(), "numbered".to_string()],
                        &[],
                        cancel,
                    )
                    .await?;
                if !refreshed.success() {
                    return Err(PackageExecutorError::StepFailed {
                        step: "sync_firewall_ports".to_string(),
                        reason: format!(
                            "ufw status numbered refresh failed: {}",
                            refreshed.combined_output()
                        ),
                    });
                }
                let mut stale_nums: Vec<usize> = parse_ufw_numbered(&refreshed.stdout)
                    .into_iter()
                    .filter(|r| r.comment == tag && !desired_set.contains(&r.to_spec))
                    .map(|r| r.num)
                    .collect();
                stale_nums.sort_unstable_by(|a, b| b.cmp(a));
                let removed = stale_nums.len();
                for num in stale_nums {
                    let out = self
                        .runner
                        .run_command(
                            "ufw",
                            &["--force".to_string(), "delete".to_string(), num.to_string()],
                            &[],
                            cancel,
                        )
                        .await?;
                    if !out.success() {
                        return Err(PackageExecutorError::StepFailed {
                            step: "sync_firewall_ports".to_string(),
                            reason: format!(
                                "ufw --force delete {} failed: {}",
                                num,
                                out.combined_output()
                            ),
                        });
                    }
                }

                return Ok(format!(
                    "synced UFW firewall rules for {} (added {}, removed {})",
                    recipe.package_id, added, removed
                ));
            }
        }

        // 2. Otherwise check active iptables/ip6tables fallback (INPUT DROP/REJECT policy or catch-all).
        let mut any_family = false;
        let mut changed = false;
        for tool in ["iptables", "ip6tables"] {
            let Ok(rules_out) = self
                .runner
                .run_command(tool, &["-S".to_string(), "INPUT".to_string()], &[], cancel)
                .await
            else {
                continue;
            };
            if !rules_out.success() || rules_out.stdout.trim().is_empty() {
                continue;
            }
            let (policy, parsed) = parse_iptables_input(&rules_out.stdout);
            let filtering_active = matches!(policy.as_str(), "DROP" | "REJECT")
                || parsed.iter().any(|r| r.is_catchall_drop_or_reject);
            let has_tagged = parsed.iter().any(|r| r.comment == tag);
            if !filtering_active && !(desired.is_empty() && has_tagged) {
                continue;
            }
            any_family = true;

            for (spec, port, proto) in &desired {
                let exists = parsed
                    .iter()
                    .any(|r| r.comment == tag && r.spec == *spec && r.target == "ACCEPT");
                if !exists {
                    let current_out = self
                        .runner
                        .run_command(tool, &["-S".to_string(), "INPUT".to_string()], &[], cancel)
                        .await?;
                    let (_, latest_rules) = parse_iptables_input(&current_out.stdout);
                    let catchall = latest_rules
                        .iter()
                        .find(|r| r.is_catchall_drop_or_reject)
                        .map(|r| r.line_num);
                    let mut args = if let Some(idx) = catchall {
                        vec!["-I".to_string(), "INPUT".to_string(), idx.to_string()]
                    } else {
                        vec!["-A".to_string(), "INPUT".to_string()]
                    };
                    args.extend([
                        "-p".to_string(),
                        proto.clone(),
                        "--dport".to_string(),
                        port.clone(),
                        "-m".to_string(),
                        "comment".to_string(),
                        "--comment".to_string(),
                        tag.clone(),
                        "-j".to_string(),
                        "ACCEPT".to_string(),
                    ]);
                    let out = self.runner.run_command(tool, &args, &[], cancel).await?;
                    if !out.success() {
                        return Err(PackageExecutorError::StepFailed {
                            step: "sync_firewall_ports".to_string(),
                            reason: format!(
                                "{} allow {} failed: {}",
                                tool,
                                spec,
                                out.combined_output()
                            ),
                        });
                    }
                    changed = true;
                }
            }

            let refreshed_out = self
                .runner
                .run_command(tool, &["-S".to_string(), "INPUT".to_string()], &[], cancel)
                .await?;
            let (_, refreshed_rules) = parse_iptables_input(&refreshed_out.stdout);
            let mut stale_lines: Vec<usize> = refreshed_rules
                .into_iter()
                .filter(|r| r.comment == tag && !desired_set.contains(&r.spec))
                .map(|r| r.line_num)
                .collect();
            stale_lines.sort_unstable_by(|a, b| b.cmp(a));
            for line_num in stale_lines {
                let out = self
                    .runner
                    .run_command(
                        tool,
                        &["-D".to_string(), "INPUT".to_string(), line_num.to_string()],
                        &[],
                        cancel,
                    )
                    .await?;
                if !out.success() {
                    return Err(PackageExecutorError::StepFailed {
                        step: "sync_firewall_ports".to_string(),
                        reason: format!(
                            "{} -D INPUT {} failed: {}",
                            tool,
                            line_num,
                            out.combined_output()
                        ),
                    });
                }
                changed = true;
            }
        }

        if !any_family {
            return Ok(format!(
                "No active firewall detected; skipping firewall port sync for {}",
                recipe.package_id
            ));
        }
        if changed {
            self.persist_iptables_rules(cancel).await?;
        }
        Ok(format!(
            "synced iptables firewall rules for {} (changed={})",
            recipe.package_id, changed
        ))
    }
}
