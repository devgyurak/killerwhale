//! Where a repository is published, as its remotes tell.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Forge {
    pub host: String,
    /// A person or an organization.
    pub owner: String,
    pub repo: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Remote {
    pub name: String,
    pub url: String,
}

impl Forge {
    /// From an address that git understands. Passwords in it are not kept. Folders, and groups inside of groups, have no
    /// owner in this sense.
    pub fn read(url: &str) -> Option<Self> {
        let (host, path) = match url.split_once("://") {
            Some(("https" | "http" | "ssh" | "git", rest)) => rest.split_once('/')?,
            Some(_) => return None,
            // The short form of ssh. A colon after a slash belongs to the name of a folder.
            None => url.split_once(':').filter(|(host, _)| !host.contains('/'))?,
        };
        let host = host.rsplit('@').next()?.split(':').next()?.to_ascii_lowercase();
        // GitHub also takes ssh through the port of the web.
        let host = if host == "ssh.github.com" { "github.com".to_owned() } else { host };
        let path = path.trim_matches('/');
        let (owner, repo) = path.strip_suffix(".git").unwrap_or(path).split_once('/')?;
        let is_name = |name: &str| {
            let is_plain = |letter: char| letter.is_ascii_alphanumeric() || matches!(letter, '-' | '_' | '.');
            !name.is_empty() && name.chars().all(is_plain) && name.chars().any(char::is_alphanumeric)
        };
        let is_known = !host.is_empty() && is_name(owner) && is_name(repo);
        is_known.then(|| Self { host, owner: owner.to_owned(), repo: repo.to_owned() })
    }

    /// Names have no large and small letters there.
    pub fn is_same(&self, other: &Self) -> bool {
        let same = |one: &str, other: &str| one.eq_ignore_ascii_case(other);
        same(&self.host, &other.host) && same(&self.owner, &other.owner) && same(&self.repo, &other.repo)
    }

    /// GitHub, or a server of it that a company runs, as its name tells.
    /// Orca: src/shared/project/host-setup/project-host-setup-projection.ts
    pub fn is_github(&self) -> bool {
        let is_called_so = ["github.", "github-", "ghe.", "ghe-"].iter().any(|start| self.host.starts_with(start));
        // Without a dot it is a name of the user's own for ssh, as in `github-work:acme/shop`, and `gh` knows no such place.
        is_called_so && self.host.contains('.')
    }

    /// A fork counts as the project it comes from, unless it has a name of its own.
    pub fn of(remotes: &[Remote]) -> Option<Self> {
        let of =
            |name: &str| remotes.iter().find(|remote| remote.name == name).and_then(|remote| Self::read(&remote.url));
        match (of("origin"), of("upstream")) {
            (Some(own), Some(parent)) if own.repo.eq_ignore_ascii_case(&parent.repo) => Some(parent),
            (Some(own), _) => Some(own),
            (None, Some(parent)) => Some(parent),
            (None, None) => match remotes {
                [only] => Self::read(&only.url),
                _ => None,
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use rstest::rstest;

    use super::*;

    fn remote(name: &str, url: &str) -> Remote {
        Remote { name: name.to_owned(), url: url.to_owned() }
    }

    #[rstest]
    #[case::web("https://github.com/acme/shop.git")]
    #[case::without_ending("https://github.com/acme/shop/")]
    #[case::with_a_password("https://me:secret@GitHub.com/acme/shop.git")]
    #[case::short("git@github.com:acme/shop.git")]
    #[case::ssh("ssh://git@github.com:22/acme/shop.git")]
    #[case::ssh_through_the_port_of_the_web("ssh://git@ssh.github.com:443/acme/shop.git")]
    fn given_address_of_a_remote_when_reading_it_then_the_owner_is_known(#[case] url: &str) {
        // Given
        let remotes = [remote("origin", url)];

        // When
        let forge = Forge::of(&remotes);

        // Then
        let expected = Forge { host: "github.com".into(), owner: "acme".into(), repo: "shop".into() };
        assert_eq!(forge, Some(expected));
    }

    #[rstest]
    #[case::github("https://github.com/acme/shop", true)]
    #[case::server_of_a_company("git@github.acme.com:web/shop.git", true)]
    #[case::server_named_after_the_product("https://ghe.acme.com/web/shop", true)]
    #[case::server_with_a_hyphen("https://github-enterprise.internal/web/shop", true)]
    #[case::short_server_with_a_hyphen("https://ghe-web.acme.com/web/shop", true)]
    #[case::own_name_for_ssh("git@github-work:acme/shop.git", false)]
    #[case::word_that_begins_so("https://ghent.example/acme/shop", false)]
    #[case::other("https://gitlab.com/acme/shop", false)]
    #[case::name_that_looks_alike("https://notgithub.com/acme/shop", false)]
    fn given_address_when_asking_whether_it_is_github_then_the_host_decides(#[case] url: &str, #[case] expected: bool) {
        // Given
        let forge = Forge::read(url);

        // When
        let is_github = forge.map(|forge| forge.is_github());

        // Then
        assert_eq!(is_github, Some(expected));
    }

    #[rstest]
    #[case::folder("/srv/git/shop.git")]
    #[case::folder_with_a_colon("./a:b/shop.git")]
    #[case::file("file:///srv/git/shop.git")]
    #[case::group_in_a_group("https://gitlab.com/acme/web/shop.git")]
    #[case::no_owner("https://github.com/shop.git")]
    #[case::other_letters("https://github.com/../shop?x=1")]
    fn given_address_without_an_owner_when_reading_it_then_nothing_is_guessed(#[case] url: &str) {
        // Given
        let remotes = [remote("origin", url)];

        // When
        let forge = Forge::of(&remotes);

        // Then
        assert_eq!(forge, None);
    }

    #[rstest]
    #[case::fork("https://github.com/acme/Shop", "acme")]
    #[case::fork_with_a_new_name("https://github.com/acme/store", "me")]
    fn given_fork_when_its_parent_is_known_then_it_counts_as_the_parent_unless_renamed(
        #[case] parent: &str,
        #[case] owner: &str,
    ) {
        // Given
        let remotes = [remote("origin", "git@github.com:me/shop.git"), remote("upstream", parent)];

        // When
        let forge = Forge::of(&remotes);

        // Then
        assert_eq!(forge.map(|forge| forge.owner).as_deref(), Some(owner));
    }
}
