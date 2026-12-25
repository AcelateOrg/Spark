//! The text one person sends another to be let in.

pub use spark_net::Invite;

/// The invite as text.
pub fn invite_line(invite: &Invite) -> String {
    invite.line(spark_net::invite::PROJECT)
}

/// A password nobody guesses, for an invite.
pub fn new_password() -> String {
    spark_net::new_secret().chars().take(12).collect()
}
