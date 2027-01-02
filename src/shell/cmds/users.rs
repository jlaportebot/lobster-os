//! Shell commands: users.

use crate::shell::prelude::*;

/// The commands of this group.
pub(in crate::shell) const BUILTINS: &[Builtin] = &[
    Builtin {
        names: &crate::wm::lock::commands::NAMES,
        run: bi_lock,
        io: Io::Console,
    },
    Builtin {
        names: &["login"],
        run: bi_login,
        io: Io::Console,
    },
    Builtin {
        names: &["su"],
        run: bi_su,
        io: Io::Console,
    },
    Builtin {
        names: &["sudo"],
        run: bi_sudo,
        io: Io::Console,
    },
    Builtin {
        names: &["passwd"],
        run: bi_passwd,
        io: Io::Console,
    },
    Builtin {
        names: &["useradd"],
        run: bi_useradd,
        io: Io::Console,
    },
    Builtin {
        names: &["userdel"],
        run: bi_userdel,
        io: Io::Console,
    },
    Builtin {
        names: &["groupadd"],
        run: bi_groupadd,
        io: Io::Console,
    },
    Builtin {
        names: &["groupdel"],
        run: bi_groupdel,
        io: Io::Console,
    },
    Builtin {
        names: &["id"],
        run: bi_id,
        io: Io::Console,
    },
    Builtin {
        names: &["whoami"],
        run: bi_whoami,
        io: Io::Console,
    },
    Builtin {
        names: &["who"],
        run: bi_who,
        io: Io::Console,
    },
    Builtin {
        names: &["userlist"],
        run: bi_userlist,
        io: Io::Console,
    },
];

/// Login command
pub(in crate::shell) fn cmd_login(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: login <username>\r\n");
        return 1;
    }
    let username = args[1];

    // Prompt for password with echo disabled using blocking read
    Uart10::puts("Password: ");
    let old_echo = crate::drivers::serial_input::echo_enabled();
    crate::drivers::serial_input::set_echo(false);
    let mut passwd_buf = [0u8; 128];
    let Some(passwd_len) = read_line_blocking(&mut passwd_buf) else {
        return 1;
    };
    crate::drivers::serial_input::set_echo(old_echo);
    Uart10::puts("\r\n");

    let password = core::str::from_utf8(&passwd_buf[..passwd_len]).unwrap_or("");
    let password = password.trim();

    // Verify credentials
    match crate::users::auth::login_user(username, password) {
        Ok(user) => {
            crate::println!("[login] Welcome, {}!", user.username);

            // Allocate session
            let tty = "tty1";
            // PID from scheduler
            let pid = crate::sched::current_pid();
            match crate::users::session::allocate_session(
                crate::users::session::SessionType::Login,
                tty,
                &user.username,
                pid,
            ) {
                Ok(_) => crate::println!("[login] Session started on {}", tty),
                Err(e) => crate::println!("[login] Warning: failed to allocate session: {}", e),
            }
            0
        }
        Err(e) => {
            crate::println!("[login] Login failed: {}", e);
            1
        }
    }
}

/// Switch user command (su)
pub(in crate::shell) fn cmd_su(args: &[&str], argc: usize) -> i32 {
    let target_user = if argc >= 2 { args[1] } else { "root" };

    // Prompt for target user's password with echo disabled using blocking read
    crate::println!("[su] Switching to user: {}", target_user);
    Uart10::puts("Password: ");
    let old_echo = crate::drivers::serial_input::echo_enabled();
    crate::drivers::serial_input::set_echo(false);
    let mut passwd_buf = [0u8; 128];
    let Some(passwd_len) = read_line_blocking(&mut passwd_buf) else {
        return 1;
    };
    crate::drivers::serial_input::set_echo(old_echo);
    Uart10::puts("\r\n");

    let password = core::str::from_utf8(&passwd_buf[..passwd_len]).unwrap_or("");
    let password = password.trim();

    // Verify credentials for target user
    match crate::users::auth::login_user(target_user, password) {
        Ok(user) => {
            crate::println!("[su] Switched to user: {}", user.username);

            // Allocate new session for target user
            let tty = "tty1";
            let pid = crate::sched::current_pid();
            match crate::users::session::allocate_session(
                crate::users::session::SessionType::Login,
                tty,
                &user.username,
                pid,
            ) {
                Ok(_) => crate::println!("[su] Session started on {}", tty),
                Err(e) => crate::println!("[su] Warning: failed to allocate session: {}", e),
            }
            0
        }
        Err(e) => {
            crate::println!("[su] Authentication failed: {}", e);
            1
        }
    }
}

/// Sudo command
pub(in crate::shell) fn cmd_sudo(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: sudo <command> [args...]\r\n");
        return 1;
    }

    // Get current user from session (simplified - would need actual session tracking)
    let current_user = "root"; // TODO: get from session

    // Check if current user can sudo
    if !crate::users::auth::can_sudo(current_user) {
        crate::println!(
            "[sudo] User '{}' is not authorized to use sudo",
            current_user
        );
        return 1;
    }

    let cmd = args[1];
    let target_user = if argc >= 3 && args[2] == "-u" {
        if argc >= 4 {
            args[3]
        } else {
            Uart10::puts("Usage: sudo [-u user] <command> [args...]\r\n");
            return 1;
        }
    } else {
        "root"
    };

    // Get target UID
    let target_uid = match crate::users::auth::sudo_uid(current_user, Some(target_user)) {
        Ok(uid) => uid,
        Err(e) => {
            crate::println!("[sudo] Failed to get target UID: {}", e);
            return 1;
        }
    };

    crate::println!(
        "[sudo] Running as user '{}' (UID {}): {}",
        target_user,
        target_uid,
        cmd
    );

    // Build command line from remaining args
    let mut cmd_line = String::new();
    let start_idx = if argc >= 3 && args[2] == "-u" { 4 } else { 2 };
    for i in start_idx..argc {
        if i > start_idx {
            cmd_line.push(' ');
        }
        cmd_line.push_str(args[i]);
    }

    // Execute command (simplified - would need process spawning with UID)
    crate::println!(
        "[sudo] Command execution not fully implemented - would spawn process with UID {}",
        target_uid
    );
    crate::println!("[sudo] Would execute: {}", cmd_line);
    0
}

/// Passwd command — set or change a user's password
pub(in crate::shell) fn cmd_passwd(args: &[&str], argc: usize) -> i32 {
    // Default to root if no user specified (initial setup scenario)
    let target_user = if argc >= 2 { args[1] } else { "root" };

    // Check if target user exists
    if !crate::users::auth::account_exists(target_user) {
        crate::println!("passwd: user '{}' does not exist", target_user);
        crate::println!("passwd: use 'useradd -m <username>' to create a new user first");
        return 1;
    }

    crate::println!("Changing password for {}", target_user);

    // Prompt for new password using blocking read
    Uart10::puts("New password: ");
    let saved_echo = crate::drivers::serial_input::echo_enabled();
    crate::drivers::serial_input::set_echo(false);
    let mut new_passwd_buf = [0u8; 128];
    let Some(new_passwd_len) = read_line_blocking(&mut new_passwd_buf) else {
        return 1;
    };
    crate::drivers::serial_input::set_echo(saved_echo);

    let new_password = core::str::from_utf8(&new_passwd_buf[..new_passwd_len])
        .unwrap_or("")
        .trim();

    // Confirm new password
    Uart10::puts("Retype new password: ");
    crate::drivers::serial_input::set_echo(false);
    let mut confirm_passwd_buf = [0u8; 128];
    let Some(confirm_passwd_len) = read_line_blocking(&mut confirm_passwd_buf) else {
        return 1;
    };
    crate::drivers::serial_input::set_echo(saved_echo);

    let confirm_password = core::str::from_utf8(&confirm_passwd_buf[..confirm_passwd_len])
        .unwrap_or("")
        .trim();

    match crate::users::policy::validate_change(new_password, confirm_password) {
        Ok(crate::users::policy::Change::Set) => {}
        Ok(crate::users::policy::Change::Remove) => {
            crate::println!("passwd: password cannot be empty (use Settings to remove it)");
            return 1;
        }
        Err(e) => {
            crate::println!("passwd: {}", e.message());
            return 1;
        }
    }

    // Change password directly (bypass old password check for admin)
    match crate::users::auth::set_password(target_user, new_password) {
        Ok(()) => {
            crate::println!(
                "passwd: password updated successfully for '{}'",
                target_user
            );
            0
        }
        Err(e) => {
            crate::println!("passwd: failed to update password: {}", e);
            1
        }
    }
}

/// Useradd command
pub(in crate::shell) fn cmd_useradd(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: useradd [options] <username>\r\n");
        Uart10::puts("  -m              Create home directory\r\n");
        Uart10::puts("  -s <shell>      Login shell (default /bin/sh)\r\n");
        Uart10::puts("  -p <password>   Set password (plaintext, stored hashed)\r\n");
        Uart10::puts("  -u <uid>        Specify UID manually\r\n");
        Uart10::puts("  -g <gid>        Primary GID (default = new GID matching UID)\r\n");
        Uart10::puts("  --help          Show this help\r\n");
        Uart10::puts("\r\nExample: useradd -m -p secret alice\r\n");
        return 1;
    }

    // Parse flags
    let mut username: Option<&str> = None;
    let mut create_home = false;
    let mut shell = "/bin/sh";
    let mut password: Option<&str> = None;
    let mut custom_uid: Option<u32> = None;
    let mut custom_gid: Option<u32> = None;
    let mut i = 1;
    while i < argc {
        match args[i] {
            "-m" => {
                create_home = true;
            }
            "-s" => {
                if i + 1 < argc {
                    shell = args[i + 1];
                    i += 1;
                }
            }
            "-p" => {
                if i + 1 < argc {
                    password = Some(args[i + 1]);
                    i += 1;
                }
            }
            "-u" => {
                if i + 1 < argc {
                    custom_uid = parse_u32(args[i + 1]);
                    i += 1;
                }
            }
            "-g" => {
                if i + 1 < argc {
                    custom_gid = parse_u32(args[i + 1]);
                    i += 1;
                }
            }
            "--help" => {
                Uart10::puts("Usage: useradd [options] <username>\r\n");
                return 0;
            }
            arg if !arg.starts_with('-') => {
                username = Some(arg);
            }
            _ => {
                crate::println!("useradd: unknown option '{}'", args[i]);
                return 1;
            }
        }
        i += 1;
    }

    let username = match username {
        Some(u) => u,
        None => {
            Uart10::puts("useradd: missing username\r\n");
            return 1;
        }
    };

    // Validate username
    if username.is_empty() || username.len() > 32 {
        Uart10::puts("useradd: invalid username length\r\n");
        return 1;
    }
    for c in username.chars() {
        if !c.is_ascii_alphanumeric() && c != '_' && c != '-' {
            crate::println!("useradd: invalid character '{}' in username", c);
            return 1;
        }
    }

    // Check if user already exists
    if crate::users::passwd::user_exists(username) {
        crate::println!("useradd: user '{}' already exists", username);
        return 1;
    }

    // Find next available UID (start from 1000, skip system UIDs)
    let next_uid = if let Some(uid) = custom_uid {
        // Check it's not already taken
        let users = crate::users::passwd::get_all_users();
        for user in &users {
            if user.uid == uid {
                crate::println!("useradd: UID {} already in use", uid);
                return 1;
            }
        }
        uid
    } else {
        let mut uid = 1000;
        let users = crate::users::passwd::get_all_users();
        for user in &users {
            // Only consider UIDs in the normal user range (1000+)
            if user.uid >= uid && user.uid < 65534 {
                uid = user.uid + 1;
            }
        }
        uid
    };

    // Find next available GID (start from 1000, skip system GIDs)
    let next_gid = if let Some(gid) = custom_gid {
        gid
    } else {
        let mut gid = 1000;
        let groups = crate::users::group::get_all_groups();
        for group in &groups {
            if group.gid >= gid && group.gid < 65534 {
                gid = group.gid + 1;
            }
        }
        gid
    };

    // Create user entry
    let home = alloc::format!("/home/{}", username);
    let user_entry =
        crate::users::passwd::PasswdEntry::new(username, next_uid, next_gid, &home, shell);

    // Create shadow entry — hash the provided password, else no password
    let shadow_hash = password.map_or(alloc::string::String::new(), crate::users::hash_password);
    let shadow_entry = crate::users::shadow::ShadowEntry::new(username, &shadow_hash);

    // Create user's primary group
    let group_entry = crate::users::group::GroupEntry::new(username, next_gid);

    let Some((mut users, mut shadows, mut groups)) = load_accounts("useradd") else {
        return 1;
    };

    // Write passwd file
    users.push(user_entry);
    if let Err(e) = crate::users::passwd::write_passwd_file(&users) {
        crate::println!("useradd: failed to write /etc/passwd: {:?}", e);
        return 1;
    }

    // Write shadow file
    shadows.push(shadow_entry);
    if let Err(e) = crate::users::shadow::write_shadow_file(&shadows) {
        crate::println!("useradd: failed to write /etc/shadow: {:?}", e);
        return 1;
    }

    // Write group file
    groups.push(group_entry);
    if let Err(e) = crate::users::group::write_group_file(&groups) {
        crate::println!("useradd: failed to write /etc/group: {:?}", e);
        return 1;
    }

    // Create home directory if requested or by default
    let _ = crate::vfs::api::create_dir("/home");
    let _ = crate::vfs::api::create_dir(&alloc::format!("/home/{}", username));

    if create_home {
        crate::println!(
            "useradd: created user '{}' (UID={}, GID={}) with home /home/{}",
            username,
            next_uid,
            next_gid,
            username
        );
    } else {
        crate::println!(
            "useradd: created user '{}' (UID={}, GID={})",
            username,
            next_uid,
            next_gid
        );
    }

    if password.is_some() {
        crate::println!("useradd: password set for '{}'", username);
    } else {
        crate::println!(
            "useradd: account locked - use 'passwd {}' to set password",
            username
        );
    }

    0
}

/// Userdel command
pub(in crate::shell) fn cmd_userdel(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: userdel <username>\r\n");
        return 1;
    }

    let username = args[1];

    // Check if user exists
    if !crate::users::passwd::user_exists(username) {
        crate::println!("[userdel] User '{}' does not exist", username);
        return 1;
    }

    let Some((mut users, mut shadows, mut groups)) = load_accounts("userdel") else {
        return 1;
    };

    // Remove from passwd
    let user_idx = users.iter().position(|u| u.username == username);
    if let Some(idx) = user_idx {
        users.remove(idx);
        if let Err(e) = crate::users::passwd::write_passwd_file(&users) {
            crate::println!("[userdel] Failed to write /etc/passwd: {:?}", e);
            return 1;
        }
    }

    // Remove from shadow
    let shadow_idx = shadows.iter().position(|s| s.username == username);
    if let Some(idx) = shadow_idx {
        shadows.remove(idx);
        if let Err(e) = crate::users::shadow::write_shadow_file(&shadows) {
            crate::println!("[userdel] Failed to write /etc/shadow: {:?}", e);
            return 1;
        }
    }

    // Remove from group (user's primary group and memberships)
    // Remove user from group memberships
    for group in &mut groups {
        group.remove_member(username);
    }
    // Remove user's primary group if it exists and has no other members
    let user_primary_group_idx = groups.iter().position(|g| g.name == username);
    if let Some(idx) = user_primary_group_idx {
        // Only remove if no other members
        if groups[idx].members.is_empty() {
            groups.remove(idx);
        }
    }
    if let Err(e) = crate::users::group::write_group_file(&groups) {
        crate::println!("[userdel] Failed to write /etc/group: {:?}", e);
        return 1;
    }

    // Remove home directory (optional - would need recursive rm)
    // let _ = crate::vfs::api::remove(&alloc::format!("/home/{}", username));

    crate::println!("[userdel] User '{}' deleted", username);
    0
}

/// The account lists, or `None` after saying why `command` changes nothing.
pub(in crate::shell) fn load_accounts(command: &str) -> Option<crate::users::Accounts> {
    crate::users::load_accounts()
        .map_err(|err| {
            crate::println!("{command}: cannot read the account files: {err:?}; nothing changed");
        })
        .ok()
}

/// Groupadd command
pub(in crate::shell) fn cmd_groupadd(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: groupadd <groupname>\r\n");
        return 1;
    }

    let groupname = args[1];

    // Check if group already exists
    if crate::users::group::group_exists(groupname) {
        crate::println!("[groupadd] Group '{}' already exists", groupname);
        return 1;
    }

    // Find next available GID (start from 1000)
    let mut next_gid = 1000;
    let groups = crate::users::group::get_all_groups();
    for group in &groups {
        if group.gid >= next_gid {
            next_gid = group.gid + 1;
        }
    }

    // Create group entry
    let group_entry = crate::users::group::GroupEntry::new(groupname, next_gid);

    // Add to group
    let Some((_, _, mut groups)) = load_accounts("groupadd") else {
        return 1;
    };
    groups.push(group_entry);
    if let Err(e) = crate::users::group::write_group_file(&groups) {
        crate::println!("[groupadd] Failed to write /etc/group: {:?}", e);
        return 1;
    }

    crate::println!("[groupadd] Group '{}' added (GID={})", groupname, next_gid);
    0
}

/// Groupdel command
pub(in crate::shell) fn cmd_groupdel(args: &[&str], argc: usize) -> i32 {
    if argc < 2 {
        Uart10::puts("Usage: groupdel <groupname>\r\n");
        return 1;
    }

    let groupname = args[1];

    // Check if group exists
    if !crate::users::group::group_exists(groupname) {
        crate::println!("[groupdel] Group '{}' does not exist", groupname);
        return 1;
    }

    // Check if group is a user's primary group
    let users = crate::users::passwd::get_all_users();
    for user in &users {
        if user.gid
            == crate::users::group::find_group(groupname)
                .map(|g| g.gid)
                .unwrap_or(0)
        {
            crate::println!(
                "[groupdel] Cannot delete group '{}': it is the primary group of user '{}'",
                groupname,
                user.username
            );
            return 1;
        }
    }

    // Remove from group
    let Some((_, _, mut groups)) = load_accounts("groupdel") else {
        return 1;
    };
    let group_idx = groups.iter().position(|g| g.name == groupname);
    if let Some(idx) = group_idx {
        groups.remove(idx);
        if let Err(e) = crate::users::group::write_group_file(&groups) {
            crate::println!("[groupdel] Failed to write /etc/group: {:?}", e);
            return 1;
        }
    }

    crate::println!("[groupdel] Group '{}' deleted", groupname);
    0
}

/// ID command
pub(in crate::shell) fn cmd_id(args: &[&str], argc: usize) -> i32 {
    let username = if argc >= 2 {
        args[1]
    } else {
        // Current user - would need session tracking
        "current_user"
    };

    crate::println!("[id] Showing ID for: {}", username);
    crate::println!("[id] Not fully implemented");
    0
}

/// Whoami command
pub(in crate::shell) fn cmd_whoami(_args: &[&str], _argc: usize) -> i32 {
    // Current user - would need session tracking
    crate::println!("{}", crate::users::current_user());
    0
}

/// who — show logged-in users
pub(in crate::shell) fn cmd_userlist() -> i32 {
    let cur = crate::users::current_user();
    for name in crate::users::login_users() {
        let uid = crate::users::passwd::find_user(&name).map_or(1000, |e| e.uid);
        crate::println!(
            "{:<16} uid={:<6} home=/home/{}{}",
            name,
            uid,
            name,
            if name == cur { "  (current)" } else { "" }
        );
    }
    0
}

pub(in crate::shell) fn cmd_who() -> i32 {
    let pid = crate::sched::current_pid();
    crate::println!("USER      TTY      PID     LOGIN@");
    crate::println!("root      tty1     1       (boot)");
    for sess in crate::users::get_active_sessions() {
        crate::println!(
            "{:<9} {:<8} {:<7} (login)",
            sess.username,
            sess.tty,
            sess.pid
        );
    }
    crate::println!("(current PID: {})", pid);
    0
}

fn bi_lock(ctx: &Ctx) -> i32 {
    let (code, text) = crate::wm::lock::commands::run_with_args(ctx.args[0], ctx.args);
    ctx.out.puts(&text);
    code
}

fn bi_login(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_login(args, argc)
}

fn bi_su(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_su(args, argc)
}

fn bi_sudo(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_sudo(args, argc)
}

fn bi_passwd(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_passwd(args, argc)
}

fn bi_useradd(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_useradd(args, argc)
}

fn bi_userdel(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_userdel(args, argc)
}

fn bi_groupadd(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_groupadd(args, argc)
}

fn bi_groupdel(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_groupdel(args, argc)
}

fn bi_id(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_id(args, argc)
}

fn bi_whoami(ctx: &Ctx) -> i32 {
    let args = ctx.args;
    let argc = ctx.args.len();
    cmd_whoami(args, argc)
}

fn bi_who(_ctx: &Ctx) -> i32 {
    cmd_who()
}

fn bi_userlist(_ctx: &Ctx) -> i32 {
    cmd_userlist()
}
