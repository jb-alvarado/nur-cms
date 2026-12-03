use std::path::PathBuf;

use clap::Parser;
use inquire::{Password, PasswordDisplayMode, Select, Text};
use sqlx::{Pool, Postgres};

use crate::{
    db::{
        fields::{AuthRoleFields, Table},
        handles,
        models::{AuthRole, AuthUser, Role},
        queries::QueryObj,
    },
    utils::errors::NurError,
};

#[derive(Parser, Debug, Clone)]
#[clap(version,
    about = "nurCMS backend server",
    long_about = None)]
pub struct Args {
    #[clap(short, long, help = "Add user with role")]
    pub add_user: bool,

    #[clap(
        long,
        conflicts_with_all = ["add_user", "import_markdown"],
        help = "Select an existing user and set a new password"
    )]
    pub set_password: bool,

    #[clap(short, long, help = "Import Markdown files from given path")]
    pub import_markdown: Option<PathBuf>,

    #[clap(long, help = "Media folder for Markdown import")]
    pub import_media: Option<PathBuf>,

    #[clap(long, help = "Ignore files from import by its names")]
    pub ignore_files: Option<Vec<PathBuf>>,

    #[clap(short, long, help = "Override the configured listen address")]
    pub listen: Option<String>,

    #[clap(long, help = "Disable two-factor authentication")]
    pub disable_two_factor: bool,
}

pub async fn add_user(pool: &Pool<Postgres>) -> Result<(), NurError> {
    let query: QueryObj<AuthRoleFields> = QueryObj::default();

    let resp =
        handles::select_record::<AuthRoleFields, AuthRole>(pool, &Table::AuthRoles, query).await?;
    let role_list: Vec<Role> = resp.results.iter().map(|r| r.name.clone()).collect();

    let email = Text::new("Email:").prompt()?;
    let first_name = Text::new("First Name:").prompt()?;
    let last_name = Text::new("Last Name:").prompt()?;
    let username = Text::new("Username:").prompt()?;
    let password = Password::new("Password:")
        .with_display_mode(PasswordDisplayMode::Masked)
        .prompt()?;

    let role_name = Select::new("User role:", role_list).prompt()?;
    let role = resp.results.iter().find(|r| r.name == role_name).unwrap();
    let user = AuthUser::new(email, username, first_name, last_name, password, role.id);

    handles::insert_auth_user(pool, &user).await?;

    Ok(())
}

pub async fn set_password(pool: &Pool<Postgres>) -> Result<(), NurError> {
    let users: Vec<(i32, String)> =
        sqlx::query_as("SELECT id, username FROM auth_users ORDER BY lower(username), id")
            .fetch_all(pool)
            .await?;
    if users.is_empty() {
        return Err(NurError::BadRequest("No users exist.".into()));
    }

    let options = users
        .iter()
        .map(|(_, username)| terminal_username(username))
        .collect();
    let (selected, password) = tokio::task::spawn_blocking(move || {
        let selected = Select::new("Select a user:", options).raw_prompt()?;
        let password = Password::new("New password:")
            .with_display_mode(PasswordDisplayMode::Masked)
            .with_custom_confirmation_message("Confirm new password:")
            .prompt()?;
        Ok::<_, NurError>((selected, password))
    })
    .await??;

    handles::set_password(pool, users[selected.index].0, password).await?;
    println!("Password updated for {}.", selected.value);

    Ok(())
}

fn terminal_username(username: &str) -> String {
    let mut label = String::new();
    for character in username.chars() {
        if character.is_control()
            || matches!(
                character,
                '\\' | '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
            )
        {
            label.extend(character.escape_default());
        } else {
            label.push(character);
        }
    }
    label
}

#[cfg(test)]
mod tests {
    use super::terminal_username;

    #[test]
    fn terminal_username_preserves_visible_text_and_escapes_control_characters() {
        assert_eq!(terminal_username("Jörg"), "Jörg");
        assert_eq!(terminal_username("one\ntwo\u{1b}"), "one\\ntwo\\u{1b}");
        assert_eq!(terminal_username("name\u{202e}"), "name\\u{202e}");
    }
}
