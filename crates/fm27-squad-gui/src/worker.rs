//! The thread that owns the game connection. The window sends [`Command`]s and reads [`Event`]s; no memory is read on
//! the window's thread, so a slow read never freezes it.

use std::collections::HashSet;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

use fm27_growth_model::{
    Candidate, FilledSquad, GrowthSettings, Ymd, age_tenths_on, build_squad, depth_quotas, parse_formation,
};
use fmlibre_core::{AgreedMove, ArraySource, FmDate, PlayerSummary, Session, TeamPlayer, find_game};
use fmlibre_mem::Process;

/// How often the squad is read.
pub const REFRESH: Duration = Duration::from_secs(30);

/// How long to wait before looking for the game again.
const RECONNECT: Duration = Duration::from_secs(3);

/// How often the worker wakes to connect, refresh or take a command.
const TICK: Duration = Duration::from_millis(500);

pub enum Command {
    Refresh,
    Settings(GrowthSettings),
}

pub enum Event {
    Status(String),
    Connected,
    Report(Box<Result<SquadView, String>>),
}

/// One report, with the game date and the counts the status line shows.
pub struct SquadView {
    pub squad: FilledSquad,
    pub date: Option<String>,
    /// How many players the controlled teams list, each once.
    pub players: usize,
    /// How many of them are left out because a move away is agreed, and how many players are added because a move to
    /// the club is agreed.
    pub leaving: usize,
    pub joining: usize,
    /// Why the agreed moves could not be read, when they could not.
    pub transfer_error: Option<String>,
    pub updated: String,
}

struct Read {
    date: Option<FmDate>,
    candidates: Vec<Candidate>,
    leaving: usize,
    joining: usize,
    transfer_error: Option<String>,
}

/// Starts the worker thread and gives the window its ends of the two channels.
pub fn spawn(settings: GrowthSettings) -> (Sender<Command>, Receiver<Event>) {
    let (commands, inbox) = std::sync::mpsc::channel();
    let (events, outbox) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("fm27-squad".to_owned())
        .spawn(move || run(inbox, events, settings))
        .expect("the worker thread starts");
    (commands, outbox)
}

fn run(commands: Receiver<Command>, events: Sender<Event>, mut settings: GrowthSettings) {
    let mut session: Option<Session> = None;
    let mut read: Option<Read> = None;
    let mut next_connect = Instant::now();
    let mut next_refresh = Instant::now();
    let mut last_connect_error: Option<String> = None;

    loop {
        if session.is_none() && Instant::now() >= next_connect {
            connect(&mut session, &events, &mut last_connect_error);
            if session.is_some() {
                next_refresh = Instant::now();
            } else {
                next_connect = Instant::now() + RECONNECT;
            }
        }

        if session.is_some() && Instant::now() >= next_refresh {
            read_now(session.as_ref(), &settings, &events, &mut read);
            next_refresh = Instant::now() + REFRESH;
        }

        let command = match commands.recv_timeout(TICK) {
            Ok(command) => Some(command),
            Err(RecvTimeoutError::Timeout) => None,
            Err(RecvTimeoutError::Disconnected) => break,
        };

        if let Some(command) = command {
            match command {
                Command::Refresh => {
                    if session.is_some() {
                        read_now(session.as_ref(), &settings, &events, &mut read);
                        next_refresh = Instant::now() + REFRESH;
                    }
                }
                Command::Settings(new) => {
                    settings = new;
                    // A formation change does not need a new memory read: the players are the same.
                    if let Some(read) = read.as_ref() {
                        report(read, &settings, &events);
                    }
                }
            }
        }

        // Keep the wait between reads short so the window's own commands are taken promptly.
        if session.is_some() && Instant::now() >= next_refresh {
            read_now(session.as_ref(), &settings, &events, &mut read);
            next_refresh = Instant::now() + REFRESH;
        }
    }
}

fn connect(session: &mut Option<Session>, events: &Sender<Event>, last_error: &mut Option<String>) {
    match open() {
        Ok(connected) => {
            let summary = summarize(&connected);
            *session = Some(connected);
            *last_error = None;
            let _ = events.send(Event::Connected);
            let _ = events.send(Event::Status(summary));
        }
        Err(error) => {
            *session = None;
            // Retrying every few seconds must not flood the window with the same failure.
            if last_error.as_deref() != Some(error.as_str()) {
                let _ = events.send(Event::Connected);
                let _ = events.send(Event::Status(error.clone()));
            }
            *last_error = Some(error);
        }
    }
}

fn open() -> Result<Session, String> {
    let pid = find_game(None).map_err(|error| error.to_string())?;
    let process = Process::open_read_write(pid).map_err(|error| error.to_string())?;
    Session::connect(process, ArraySource::ProfileFirst).map_err(|error| error.to_string())
}

fn summarize(session: &Session) -> String {
    let mut lines = vec![format!("Connected: {}", session.game.name())];
    lines.push(match session.game_date() {
        Some(date) => format!("In-game date: {}", date_text(date)),
        None => "In-game date: not readable (is a save loaded?)".to_owned(),
    });
    match session.human_clubs() {
        Ok(clubs) if clubs.is_empty() => lines.push("Human manager clubs: none".to_owned()),
        Ok(clubs) => {
            let names: Vec<&str> = clubs.iter().map(|club| club.name.as_str()).collect();
            lines.push(format!("Human manager clubs: {}", names.join(", ")));
        }
        Err(error) => lines.push(format!("Human manager clubs: {error}")),
    }
    lines.join(" | ")
}

fn read_now(session: Option<&Session>, settings: &GrowthSettings, events: &Sender<Event>, cache: &mut Option<Read>) {
    let Some(session) = session else {
        return;
    };
    match read_squad(session) {
        Ok(read) => {
            report(&read, settings, events);
            *cache = Some(read);
        }
        Err(error) => {
            let _ = events.send(Event::Report(Box::new(Err(error))));
        }
    }
}

/// Reads the human managers' clubs, their teams and their B teams, with their players once. A player with a move away
/// agreed is left out, and a player with a move to the club agreed is added, as the squad the game will have. Only reads
/// memory.
fn read_squad(session: &Session) -> Result<Read, String> {
    let date = session.game_date();
    let clubs = session.human_clubs()?;
    let mut teams: Vec<u64> = Vec::new();
    for club in &clubs {
        teams.extend(session.team_objects_at(club.address, club.uid).unwrap_or_default());
        teams.extend(session.linked_team_addresses(club.address));
    }
    teams.sort_unstable();
    teams.dedup();
    let own: HashSet<u64> = teams.iter().copied().collect();

    // The transfers the game has agreed are read once; a build that cannot read them leaves the squad as it is.
    let (moves, transfer_error) = match session.agreed_moves() {
        Ok(moves) => (moves, None),
        Err(error) => (Vec::new(), Some(error.to_string())),
    };

    // Every player of ours, each once. A move away is agreed for a player of ours when the team he joins is not ours:
    // an offer for a free move names no team that employs him, so the players tell which moves are away.
    let mut roster = Vec::new();
    let mut roster_uids = HashSet::new();
    for team in teams {
        for player in session.team_players(team).unwrap_or_default() {
            if roster_uids.insert(player.uid) {
                roster.push(player);
            }
        }
    }
    let (leaving, joining_uids) = classify_moves(&own, &roster_uids, &moves);

    let mut candidates = Vec::new();
    let mut left = 0;
    for player in roster {
        if leaving.contains(&player.uid) {
            left += 1;
            continue;
        }
        // A player whose current team is not one of ours plays for another club on loan.
        let loaned_out = player.team.is_some_and(|team| !own.contains(&team));
        if let Some(candidate) = candidate(&player, date, loaned_out) {
            candidates.push(candidate);
        }
    }

    // A player whose move to one of our teams is agreed plays here from the day the game makes it.
    let mut joining = 0;
    for moved in moves.iter().filter(|moved| joining_uids.contains(&moved.uid)) {
        if let Some(candidate) = candidate(&moved.player, date, false) {
            candidates.push(candidate);
            joining += 1;
        }
    }
    Ok(Read { date, candidates, leaving: left, joining, transfer_error })
}

/// A move as far as the club is concerned: which player it moves and the team he joins.
trait MoveFacts {
    fn uid(&self) -> u32;
    fn buyer(&self) -> u64;
}

impl MoveFacts for AgreedMove {
    fn uid(&self) -> u32 {
        self.uid
    }

    fn buyer(&self) -> u64 {
        self.buyer_team
    }
}

/// Splits the agreed moves into the players who leave the club and the ones who join it. A player in the roster whose
/// buyer is not one of the club's teams leaves; a player whose buyer is one of them and who is not already counted joins.
/// A player with both kinds of move is leaving. The depth table and the sell list share this result.
fn classify_moves(own: &HashSet<u64>, roster: &HashSet<u32>, moves: &[impl MoveFacts]) -> (HashSet<u32>, HashSet<u32>) {
    let leaving: HashSet<u32> = moves
        .iter()
        .filter(|moved| roster.contains(&moved.uid()) && !own.contains(&moved.buyer()))
        .map(MoveFacts::uid)
        .collect();
    let mut counted = roster.clone();
    let joining = moves
        .iter()
        .filter(|moved| own.contains(&moved.buyer()) && !leaving.contains(&moved.uid()) && counted.insert(moved.uid()))
        .map(MoveFacts::uid)
        .collect();
    (leaving, joining)
}

/// The fields of a player the squad rules need, from the team lists and from a transfer offer alike.
trait PlayerFacts {
    fn uid(&self) -> u32;
    fn name(&self) -> &str;
    fn date_of_birth(&self) -> Option<FmDate>;
    fn current_ability(&self) -> u16;
    fn potential_ability(&self) -> i16;
    fn positions(&self) -> &[&'static str];
    fn transfer_listed(&self) -> bool;
}

impl PlayerFacts for TeamPlayer {
    fn uid(&self) -> u32 {
        self.uid
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn date_of_birth(&self) -> Option<FmDate> {
        self.date_of_birth
    }

    fn current_ability(&self) -> u16 {
        self.current_ability
    }

    fn potential_ability(&self) -> i16 {
        self.potential_ability
    }

    fn positions(&self) -> &[&'static str] {
        &self.positions
    }

    fn transfer_listed(&self) -> bool {
        self.transfer_listed
    }
}

impl PlayerFacts for PlayerSummary {
    fn uid(&self) -> u32 {
        self.uid
    }

    fn name(&self) -> &str {
        &self.name
    }

    fn date_of_birth(&self) -> Option<FmDate> {
        self.date_of_birth
    }

    fn current_ability(&self) -> u16 {
        self.current_ability
    }

    fn potential_ability(&self) -> i16 {
        self.potential_ability
    }

    fn positions(&self) -> &[&'static str] {
        &self.positions
    }

    fn transfer_listed(&self) -> bool {
        self.transfer_listed
    }
}

/// One player as the squad rules see him; `None` when the game's PA is a range or the other values make no sense.
fn candidate(player: &impl PlayerFacts, date: Option<FmDate>, loaned_out: bool) -> Option<Candidate> {
    // FM keeps PA as a range with negative values; the Python tool skips those records too.
    if !(1..=200).contains(&i32::from(player.current_ability()))
        || !(1..=200).contains(&i32::from(player.potential_ability()))
    {
        return None;
    }
    let age = match (player.date_of_birth(), date) {
        (Some(birth), Some(today)) => {
            age_tenths_on(Ymd::new(birth.year, birth.month, birth.day), Ymd::new(today.year, today.month, today.day))
        }
        _ => None,
    };
    Some(Candidate {
        uid: player.uid(),
        name: player.name().to_owned(),
        age,
        ca: player.current_ability(),
        pa: player.potential_ability(),
        positions: player.positions().iter().map(|position| (*position).to_owned()).collect(),
        loaned_out,
        transfer_listed: player.transfer_listed(),
    })
}

fn report(read: &Read, settings: &GrowthSettings, events: &Sender<Event>) {
    // The window validates the formation as it is typed; this is the last line of defence.
    let formation =
        parse_formation(&settings.formation).and_then(|formation| depth_quotas(&formation).map(|_| formation));
    if let Err(error) = formation {
        let _ = events.send(Event::Report(Box::new(Err(format!("Formation: {error}")))));
        return;
    }
    match build_squad(&read.candidates, settings) {
        Ok(squad) => {
            let _ = events.send(Event::Report(Box::new(Ok(SquadView {
                date: read.date.map(date_text),
                players: read.candidates.len(),
                leaving: read.leaving,
                joining: read.joining,
                transfer_error: read.transfer_error.clone(),
                updated: chrono::Local::now().format("%H:%M:%S").to_string(),
                squad,
            }))));
        }
        Err(error) => {
            let _ = events.send(Event::Report(Box::new(Err(error))));
        }
    }
}

fn date_text(date: FmDate) -> String {
    format!("{:04}-{:02}-{:02}", date.year, date.month, date.day)
}

#[cfg(test)]
mod tests {
    use super::*;

    struct StubMove {
        uid: u32,
        buyer: u64,
    }

    impl MoveFacts for StubMove {
        fn uid(&self) -> u32 {
            self.uid
        }

        fn buyer(&self) -> u64 {
            self.buyer
        }
    }

    #[test]
    fn an_agreed_move_takes_a_player_out_and_brings_one_in() {
        let own = HashSet::from([10, 11]);
        let roster = HashSet::from([1, 2, 3]);
        let moves = [
            StubMove { uid: 1, buyer: 20 }, // another club: leaves
            StubMove { uid: 2, buyer: 10 }, // one of ours: stays
            StubMove { uid: 4, buyer: 11 }, // one of ours: joins
            StubMove { uid: 5, buyer: 20 }, // another club, not ours: ignored
        ];
        let (leaving, joining) = classify_moves(&own, &roster, &moves);
        assert_eq!(leaving, HashSet::from([1]));
        assert_eq!(joining, HashSet::from([4]));
    }

    #[test]
    fn a_player_with_moves_both_ways_is_leaving() {
        let own = HashSet::from([10]);
        let roster = HashSet::from([1]);
        let moves = [StubMove { uid: 1, buyer: 20 }, StubMove { uid: 1, buyer: 10 }];
        let (leaving, joining) = classify_moves(&own, &roster, &moves);
        assert_eq!(leaving, HashSet::from([1]));
        assert!(joining.is_empty());
    }
}
