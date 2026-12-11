/// Package names come from the publisher's store listing.
pub struct Game {
    pub title: &'static str,
    pub package: &'static str,
}

impl Game {
    pub fn market_url(&self) -> String {
        format!("market://details?id={}", self.package)
    }

    pub fn play_url(&self) -> String {
        format!(
            "https://play.google.com/store/apps/details?id={}",
            self.package
        )
    }
}

pub const BRAWL_STARS: Game = Game {
    title: "Brawl Stars",
    package: "com.supercell.brawlstars",
};
