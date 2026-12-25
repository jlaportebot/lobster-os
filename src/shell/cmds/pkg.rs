//! Shell commands: pkg.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    #[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
    Builtin {
        names: &["pkg"],
        run: bi_pkg,
        io: Io::Console,
    },
    #[cfg(all(feature = "qemu", target_arch = "aarch64"))]
    Builtin {
        names: &["pkg", "apt"],
        run: bi_pkg_2,
        io: Io::Console,
    },
    #[cfg(target_arch = "x86_64")]
    Builtin {
        names: &["pkg", "apt"],
        run: bi_pkg_3,
        io: Io::Console,
    },
];

/// Package manager command
pub(in crate::shell) fn cmd_pkg(args: &[&str], argc: usize, out: &ShellOut) -> i32 {
    if argc < 2 {
        out.puts("Usage: pkg <update|upgrade|search|install|remove|list|info> [args]\r\n");
        return 1;
    }
    match args[1] {
        "update" => {
            out.puts("Updating package index...\r\n");
            // Initialize installer and update repositories
            match crate::pkg::install::Installer::new() {
                Ok(mut installer) => match installer.update() {
                    Ok(()) => {
                        out.puts("Package index updated successfully.\r\n");
                        0
                    }
                    Err(e) => {
                        out.puts(&alloc::format!("pkg update failed: {:?}\r\n", e));
                        1
                    }
                },
                Err(e) => {
                    out.puts(&alloc::format!(
                        "Failed to initialize package manager: {:?}\r\n",
                        e
                    ));
                    1
                }
            }
        }
        "upgrade" => {
            out.puts("Upgrading packages...\r\n");
            match crate::pkg::install::Installer::new() {
                Ok(mut installer) => match installer.upgrade() {
                    Ok(()) => {
                        out.puts("Upgrade complete.\r\n");
                        0
                    }
                    Err(e) => {
                        out.puts(&alloc::format!("pkg upgrade failed: {:?}\r\n", e));
                        1
                    }
                },
                Err(e) => {
                    out.puts(&alloc::format!(
                        "Failed to initialize package manager: {:?}\r\n",
                        e
                    ));
                    1
                }
            }
        }
        "search" => {
            if argc < 3 {
                Uart10::puts("Usage: pkg search <query>\r\n");
                return 1;
            }
            let query = args[2];
            match crate::pkg::install::Installer::new() {
                Ok(installer) => {
                    let results = installer.search(query);
                    if results.is_empty() {
                        Uart10::puts("No packages found.\r\n");
                    } else {
                        for (repo, pkg) in results {
                            crate::println!(
                                "  {}/{} {} - {}",
                                repo,
                                pkg.name,
                                pkg.version,
                                pkg.description
                            );
                        }
                    }
                    0
                }
                Err(e) => {
                    out.puts(&alloc::format!(
                        "Failed to initialize package manager: {:?}\r\n",
                        e
                    ));
                    1
                }
            }
        }
        "install" => {
            if argc < 3 {
                Uart10::puts("Usage: pkg install <package>\r\n");
                return 1;
            }
            let pkg_name = args[2];
            Uart10::puts("Installing ");
            Uart10::puts(pkg_name);
            Uart10::puts("...\r\n");
            match crate::pkg::install::Installer::new() {
                Ok(mut installer) => match installer.install(pkg_name) {
                    Ok(()) => {
                        crate::println!("Package '{}' installed successfully.", pkg_name);
                        0
                    }
                    Err(e) => {
                        crate::println!("pkg install failed: {:?}", e);
                        1
                    }
                },
                Err(e) => {
                    out.puts(&alloc::format!(
                        "Failed to initialize package manager: {:?}\r\n",
                        e
                    ));
                    1
                }
            }
        }
        "remove" => {
            if argc < 3 {
                Uart10::puts("Usage: pkg remove <package>\r\n");
                return 1;
            }
            let pkg_name = args[2];
            Uart10::puts("Removing ");
            Uart10::puts(pkg_name);
            Uart10::puts("...\r\n");
            match crate::pkg::install::Installer::new() {
                Ok(mut installer) => match installer.remove(pkg_name) {
                    Ok(()) => {
                        crate::println!("Package '{}' removed successfully.", pkg_name);
                        0
                    }
                    Err(e) => {
                        crate::println!("pkg remove failed: {:?}", e);
                        1
                    }
                },
                Err(e) => {
                    out.puts(&alloc::format!(
                        "Failed to initialize package manager: {:?}\r\n",
                        e
                    ));
                    1
                }
            }
        }
        "list" => match crate::pkg::install::Installer::new() {
            Ok(installer) => {
                let packages = installer.list();
                if packages.is_empty() {
                    Uart10::puts("No packages installed.\r\n");
                } else {
                    Uart10::puts("Installed packages:\r\n");
                    for pkg in packages {
                        crate::println!(
                            "  {} {} (installed: {})",
                            pkg.metadata.name,
                            pkg.metadata.version,
                            pkg.install_time
                        );
                    }
                }
                0
            }
            Err(e) => {
                out.puts(&alloc::format!(
                    "Failed to initialize package manager: {:?}\r\n",
                    e
                ));
                1
            }
        },
        "info" => {
            if argc < 3 {
                Uart10::puts("Usage: pkg info <package>\r\n");
                return 1;
            }
            let pkg_name = args[2];
            match crate::pkg::install::Installer::new() {
                Ok(installer) => {
                    if let Some(pkg) = installer.info(pkg_name) {
                        crate::println!("Package: {}", pkg.metadata.name);
                        crate::println!("Version: {}", pkg.metadata.version);
                        crate::println!("Description: {}", pkg.metadata.description);
                        crate::println!("Size: {} bytes", pkg.metadata.size);
                        if !pkg.metadata.dependencies.is_empty() {
                            crate::println!("Dependencies: {:?}", pkg.metadata.dependencies);
                        }
                        crate::println!("Install time: {}", pkg.install_time);
                    } else {
                        crate::println!("Package '{}' not installed.", pkg_name);
                    }
                    0
                }
                Err(e) => {
                    out.puts(&alloc::format!(
                        "Failed to initialize package manager: {:?}\r\n",
                        e
                    ));
                    1
                }
            }
        }
        "repo" => {
            if argc < 3 {
                Uart10::puts(
                    "Usage: pkg repo <add|remove|list|set-key|enable|disable|priority> [args]\r\n",
                );
                return 1;
            }
            match crate::pkg::install::Installer::new() {
                Ok(mut installer) => {
                    // Load saved repo config first
                    let _ = installer.repo_manager().load_config();
                    let result: Result<(), crate::pkg::repo::RepoError> = match args[2] {
                        "add" => {
                            if argc < 5 {
                                Uart10::puts("Usage: pkg repo add <name> <url>\r\n");
                                Err(crate::pkg::repo::RepoError::ParseError)
                            } else {
                                let name = args[3];
                                let url = args[4];
                                let config = crate::pkg::repo::RepositoryConfig::new(name, url);
                                installer.repo_manager().add_repo(config);
                                installer.repo_manager().save_config()
                            }
                        }
                        "remove" => {
                            if argc < 4 {
                                Uart10::puts("Usage: pkg repo remove <name>\r\n");
                                Err(crate::pkg::repo::RepoError::ParseError)
                            } else {
                                let name = args[3];
                                if installer.repo_manager().remove_repo(name) {
                                    installer.repo_manager().save_config()
                                } else {
                                    Uart10::puts("Repository not found\r\n");
                                    Err(crate::pkg::repo::RepoError::NotFound)
                                }
                            }
                        }
                        "list" => {
                            let repos = installer.repo_manager().list_repos();
                            if repos.is_empty() {
                                Uart10::puts("No repositories configured.\r\n");
                            } else {
                                Uart10::puts("Configured repositories:\r\n");
                                for repo in repos {
                                    let key_status = if repo.public_key.is_some() {
                                        "key: yes"
                                    } else {
                                        "key: no"
                                    };
                                    crate::println!(
                                        "  {} {} (priority: {}, verify: {}, {})",
                                        repo.name,
                                        if repo.enabled {
                                            "[enabled]"
                                        } else {
                                            "[disabled]"
                                        },
                                        repo.priority,
                                        if repo.verify_signatures { "yes" } else { "no" },
                                        key_status
                                    );
                                    crate::println!("    URL: {}", repo.url);
                                }
                            }
                            Ok(())
                        }
                        "set-key" => {
                            if argc < 5 {
                                Uart10::puts("Usage: pkg repo set-key <name> <key_hex>\r\n");
                                Err(crate::pkg::repo::RepoError::ParseError)
                            } else {
                                let name = args[3];
                                let key_hex = args[4];
                                if let Some(repo) = installer.repo_manager().get_repo_mut(name) {
                                    match repo.set_public_key(key_hex) {
                                        Ok(()) => installer.repo_manager().save_config(),
                                        Err(_) => {
                                            Uart10::puts("Invalid key format (must be 64 hex characters)\r\n");
                                            Err(crate::pkg::repo::RepoError::SignatureError)
                                        }
                                    }
                                } else {
                                    Uart10::puts("Repository not found\r\n");
                                    Err(crate::pkg::repo::RepoError::NotFound)
                                }
                            }
                        }
                        "enable" => {
                            if argc < 4 {
                                Uart10::puts("Usage: pkg repo enable <name>\r\n");
                                Err(crate::pkg::repo::RepoError::ParseError)
                            } else if let Some(repo) =
                                installer.repo_manager().get_repo_mut(args[3])
                            {
                                repo.enabled = true;
                                installer.repo_manager().save_config()
                            } else {
                                Uart10::puts("Repository not found\r\n");
                                Err(crate::pkg::repo::RepoError::NotFound)
                            }
                        }
                        "disable" => {
                            if argc < 4 {
                                Uart10::puts("Usage: pkg repo disable <name>\r\n");
                                Err(crate::pkg::repo::RepoError::ParseError)
                            } else if let Some(repo) =
                                installer.repo_manager().get_repo_mut(args[3])
                            {
                                repo.enabled = false;
                                installer.repo_manager().save_config()
                            } else {
                                Uart10::puts("Repository not found\r\n");
                                Err(crate::pkg::repo::RepoError::NotFound)
                            }
                        }
                        "priority" => {
                            if argc < 5 {
                                Uart10::puts("Usage: pkg repo priority <name> <priority>\r\n");
                                Err(crate::pkg::repo::RepoError::ParseError)
                            } else if let Some(repo) =
                                installer.repo_manager().get_repo_mut(args[3])
                            {
                                match args[4].parse::<i32>() {
                                    Ok(p) => {
                                        repo.priority = p;
                                        installer.repo_manager().save_config()
                                    }
                                    Err(_) => {
                                        Uart10::puts("Invalid priority (must be integer)\r\n");
                                        Err(crate::pkg::repo::RepoError::ParseError)
                                    }
                                }
                            } else {
                                Uart10::puts("Repository not found\r\n");
                                Err(crate::pkg::repo::RepoError::NotFound)
                            }
                        }
                        _ => {
                            Uart10::puts("Usage: pkg repo <add|remove|list|set-key|enable|disable|priority> [args]\r\n");
                            Err(crate::pkg::repo::RepoError::ParseError)
                        }
                    };
                    match result {
                        Ok(()) => 0,
                        Err(e) => {
                            crate::println!("pkg repo command failed: {:?}", e);
                            1
                        }
                    }
                }
                Err(e) => {
                    out.puts(&alloc::format!(
                        "Failed to initialize package manager: {:?}\r\n",
                        e
                    ));
                    1
                }
            }
        }
        "install-multi" => {
            if argc < 3 {
                Uart10::puts("Usage: pkg install-multi <pkg1> [pkg2] ...\r\n");
                return 1;
            }
            let pkg_names: Vec<&str> = args[2..argc].to_vec();
            match crate::pkg::install::Installer::new() {
                Ok(mut installer) => {
                    match crate::pkg::install::install_transaction(&mut installer, &pkg_names) {
                        Ok(()) => {
                            crate::println!("All packages installed successfully.");
                            0
                        }
                        Err(e) => {
                            crate::println!("pkg install-multi failed: {:?}", e);
                            1
                        }
                    }
                }
                Err(e) => {
                    out.puts(&alloc::format!(
                        "Failed to initialize package manager: {:?}\r\n",
                        e
                    ));
                    1
                }
            }
        }
        _ => {
            Uart10::puts(
                "Usage: pkg <update|search|install|remove|list|info|repo|install-multi> [args]\r\n",
            );
            1
        }
    }
}

#[cfg(all(not(feature = "qemu"), target_arch = "aarch64"))]
fn bi_pkg(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;
    cmd_pkg(args, argc, out)
}

#[cfg(all(feature = "qemu", target_arch = "aarch64"))]
fn bi_pkg_2(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    let out = ctx.out;
    cmd_pkg(args, argc, out)
}

#[cfg(target_arch = "x86_64")]
fn bi_pkg_3(ctx: &Ctx) -> i32 {
    let out = ctx.out;

    out.puts("Package manager not available on x86_64.\r\n");
    0
}
