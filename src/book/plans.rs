// SPDX-License-Identifier: BSD-3-Clause
//! Compile the pinned Natural Plan templates to constraints, then check
//! proposed visits. Only the zero-shot question goes into the task brief.
use super::*;
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize)]
enum Plan {
    Trip {
        stays: BTreeMap<String, u32>,
        flights: BTreeSet<(String, String)>,
        fixed: BTreeMap<String, (u32, u32)>,
        days: u32,
    },
    Meeting {
        start: (String, u32),
        friends: BTreeMap<String, (String, u32, u32, u32)>,
        travel: BTreeMap<String, BTreeMap<String, u32>>,
        target: usize,
    },
    Calendar {
        days: Vec<String>,
        hours: (u32, u32),
        duration: u32,
        busy: Vec<(String, u32, u32)>,
        earliest: bool,
    },
}

pub(super) fn format(t: &Value) -> &'static str {
    match string(t, "family") {
        "trip_planning.json" => {
            "JSON array of city names in order (each stay has the requested duration and flight days count in both cities)"
        }
        "meeting_planning.json" => {
            "JSON array of [friend, start, end] triples in visit order, using HH:MM"
        }
        _ => "JSON [weekday, start, end] using HH:MM",
    }
}

fn number(v: &Value) -> Option<u32> {
    if let Some(s) = v.as_str() {
        s.parse().ok()
    } else {
        v.as_u64()?.try_into().ok()
    }
}

fn size(n: u32, trip: bool) -> Option<&'static str> {
    let (minimum, small, medium) = if trip { (3, 5, 8) } else { (1, 4, 7) };
    if !(minimum..=64).contains(&n) {
        return None;
    }
    Some(if n <= small {
        "small"
    } else if n <= medium {
        "medium"
    } else {
        "large"
    })
}

pub(super) fn item(file: &str, row: &Value) -> Result<Value, String> {
    let prompt = string(row, "prompt_0shot");
    if prompt.trim().is_empty() || prompt.len() > 65536 {
        return Err("invalid zero-shot question".into());
    }
    let trip = file == "trip_planning.json";
    let n = number(&row[if trip { "num_cities" } else { "num_people" }]).ok_or("invalid size")?;
    let size = size(n, trip).ok_or("invalid size")?;
    let (plan, gold) = match file {
        "trip_planning.json" => trip_plan(row, prompt, n),
        "meeting_planning.json" => meeting_plan(row, n),
        "calendar_scheduling.json" => calendar_plan(row, prompt, n),
        _ => None,
    }
    .ok_or_else(|| format!("unsupported constraints or reference in {file}"))?;
    if !plan.valid(&gold).unwrap_or(false) {
        return Err(format!("infeasible reference in {file}"));
    }
    Ok(
        json!({"task":prompt,"size":size,"family":file,"language":"text","skill":"planning","plan":plan,"gold":gold}),
    )
}

pub(super) fn passes(t: &Value, a: &Value) -> bool {
    serde_json::from_value::<Plan>(t["plan"].clone())
        .ok()
        .and_then(|p| p.valid(a))
        == Some(true)
}

fn values(v: &Value) -> Option<Vec<String>> {
    if let Some(s) = v.as_str() {
        return Some(s.split("**").map(|x| x.trim().to_owned()).collect());
    }
    v.as_array()?
        .iter()
        .map(|x| {
            x.as_str()
                .map(String::from)
                .or_else(|| number(x).map(|n| n.to_string()))
        })
        .collect()
}

fn numbers(s: &str) -> Option<Vec<u32>> {
    s.split(|c: char| !c.is_ascii_digit())
        .filter(|x| !x.is_empty())
        .map(|x| x.parse().ok())
        .collect()
}

fn trip_plan(r: &Value, prompt: &str, n: u32) -> Option<(Plan, Value)> {
    let cities = values(&r["cities"])?;
    let durations = values(&r["durations"])?;
    if cities.len() != n as usize || cities.len() != durations.len() {
        return None;
    }
    let mut stays = BTreeMap::new();
    let mut days = 1;
    for (city, duration) in cities.into_iter().zip(durations) {
        let d = duration.parse::<u32>().ok()?;
        if city.is_empty()
            || !(1..=365).contains(&d)
            || stays.insert(city.to_lowercase(), d).is_some()
        {
            return None;
        }
        days += d - 1;
    }
    let lower = prompt.to_lowercase();
    let (intro, list) = lower.split_once("direct flights:")?;
    let intro = intro
        .strip_suffix("here are the cities that have ")
        .unwrap_or(intro);
    let mut flights = BTreeSet::new();
    for edge in list.split('.').next()?.split(',').map(str::trim) {
        let (a, b) = if let Some(pair) = edge.split_once(" and ") {
            flights.insert((pair.1.to_owned(), pair.0.to_owned()));
            pair
        } else {
            edge.strip_prefix("from ")?.split_once(" to ")?
        };
        if !stays.contains_key(a) || !stays.contains_key(b) {
            return None;
        }
        flights.insert((a.to_owned(), b.to_owned()));
    }
    let mut fixed = BTreeMap::new();
    for sentence in intro.split('.').map(str::trim) {
        let nums = numbers(sentence)?;
        if sentence.contains("in total") {
            if nums.last() != Some(&days) {
                return None;
            }
        } else if sentence.contains("day ") || sentence.starts_with("from day") {
            let [lo, hi] = nums[..] else { return None };
            let city = single_name(sentence, &stays)?;
            if fixed.insert(city, (lo, hi)).is_some() {
                return None;
            }
        } else if sentence.contains(" days") {
            if nums != [stays[&single_name(sentence, &stays)?]] {
                return None;
            }
        } else if !sentence.is_empty() && !sentence.contains("direct flights") {
            return None;
        }
    }
    let gold = trip_answer(&r["golden_plan"], &stays)?;
    Some((
        Plan::Trip {
            stays,
            flights,
            fixed,
            days,
        },
        json!(gold),
    ))
}

fn single_name<T>(s: &str, map: &BTreeMap<String, T>) -> Option<String> {
    let mut names = map.keys().filter(|k| {
        s.match_indices(k.as_str()).any(|(i, _)| {
            !s[..i].ends_with(char::is_alphanumeric)
                && !s[i + k.len()..].starts_with(char::is_alphanumeric)
        })
    });
    let name = names.next()?;
    names.next().is_none().then(|| name.clone())
}

fn trip_answer(a: &Value, stays: &BTreeMap<String, u32>) -> Option<Vec<String>> {
    if let Some(names) = a.as_array() {
        return names
            .iter()
            .map(|v| Some(v.as_str()?.trim().to_lowercase()))
            .collect();
    }
    let mut day = 1u32;
    let mut order = vec![];
    let mut destination = None;
    let lower = a.as_str()?.to_lowercase();
    for line in lower
        .split(['\n', '.', ';'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        if line.starts_with("here is") && order.is_empty() {
            continue;
        }
        if let Some((prefix, route)) = line.split_once("fly from ") {
            let (from, to) = route.split_once(" to ")?;
            if destination.is_some()
                || order.last()? != from.trim()
                || (!prefix.trim().is_empty() && numbers(prefix)? != [day])
            {
                return None;
            }
            destination = Some(to.trim());
            continue;
        }
        let name = single_name(line, stays)?;
        if destination.take().is_some_and(|d| d != name) {
            return None;
        }
        let end = day.checked_add(stays[&name])?.checked_sub(1)?;
        let nums = numbers(line)?;
        if nums != [day, end] && nums != [day, end, stays[&name]] {
            return None;
        }
        day = end;
        order.push(name);
    }
    destination.is_none().then_some(order)
}

fn clock(s: &str) -> Option<u32> {
    let upper = s.trim().to_ascii_uppercase();
    let (h, m) = upper.split_once(':')?;
    let mut h = h.parse::<u32>().ok()?;
    let minutes = m.get(..2)?.parse::<u32>().ok()?;
    match m.get(2..)?.trim() {
        "AM" | "PM" if (1..=12).contains(&h) => {
            h = h % 12 + if upper.ends_with("PM") { 12 } else { 0 }
        }
        "" if h < 24 => (),
        _ => return None,
    }
    (minutes < 60).then_some(h * 60 + minutes)
}

fn interval(s: &str) -> Option<(u32, u32)> {
    let (a, b) = s.split_once(" to ")?;
    let (a, b) = (clock(a)?, clock(b)?);
    (a < b).then_some((a, b))
}

// One visit or slot, either a JSON triple or a sentence naming exactly
// one person/day and two clock times. Canonicalise only the extracted facts.
fn slot<T>(v: &Value, names: &BTreeMap<String, T>) -> Option<(String, u32, u32)> {
    if let Some(parts) = v.as_array() {
        let [name, start, end] = parts.as_slice() else {
            return None;
        };
        return Some((
            name.as_str()?.trim().to_lowercase(),
            clock(start.as_str()?)?,
            clock(end.as_str()?)?,
        ));
    }
    let lower = v.as_str()?.to_lowercase();
    let name = single_name(&lower, names)?;
    let mut times = vec![];
    let mut words = lower
        .split(|c: char| !c.is_ascii_alphanumeric() && c != ':')
        .filter(|w| !w.is_empty())
        .peekable();
    while let Some(w) = words.next() {
        if w.contains(':') && w.starts_with(|c: char| c.is_ascii_digit()) {
            let mut time = w.to_owned();
            if matches!(words.peek(), Some(&"am" | &"pm")) {
                time.push_str(words.next()?)
            }
            times.push(clock(&time)?);
        }
    }
    let [a, b] = times[..] else { return None };
    Some((name, a, b))
}

fn meeting_plan(r: &Value, n: u32) -> Option<(Plan, Value)> {
    let mut rows = r["constraints"].as_array()?.iter();
    let arrival = rows.next()?;
    let start = (
        arrival[0].as_str()?.to_owned(),
        clock(arrival[1].as_str()?)?,
    );
    let mut friends = BTreeMap::new();
    for row in rows {
        let [name, place, window, length] = row.as_array()?.as_slice() else {
            return None;
        };
        let (lo, hi) = interval(window.as_str()?)?;
        let minutes = number(length)?;
        let key = name.as_str()?.to_lowercase();
        if key.is_empty()
            || minutes == 0
            || minutes > hi - lo
            || friends
                .insert(key, (place.as_str()?.to_owned(), lo, hi, minutes))
                .is_some()
        {
            return None;
        }
    }
    if friends.len() != n as usize {
        return None;
    }
    let travel = serde_json::from_value(r["dist_matrix"].clone()).ok()?;
    let visits = meeting_visits(&r["golden_plan"])?
        .iter()
        .map(|v| {
            let (name, a, b) = slot(v, &friends)?;
            Some(json!([name, hhmm(a), hhmm(b)]))
        })
        .collect::<Option<Vec<_>>>()?;
    if visits.is_empty() {
        return None;
    }
    Some((
        Plan::Meeting {
            start,
            friends,
            travel,
            target: visits.len(),
        },
        json!(visits),
    ))
}

// Start, travel and waiting are implicit. Recompute those from the
// source matrix even when the answer includes a narrated itinerary.
fn meeting_visits(a: &Value) -> Option<Vec<Value>> {
    let mut visits: Vec<_> = if let Some(s) = a.as_str() {
        s.trim_start_matches("SOLUTION:")
            .split(['\n', ';', '.'])
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(Value::from)
            .collect()
    } else {
        a.as_array()?.clone()
    };
    visits.retain(|v| {
        !v.as_str().is_some_and(|s| {
            s.starts_with("You start ")
                || s.starts_with("You travel ")
                || s.starts_with("You wait ")
        })
    });
    Some(visits)
}

fn calendar_plan(r: &Value, prompt: &str, n: u32) -> Option<(Plan, Value)> {
    let duration = match r["duration"]
        .as_str()
        .map(str::to_owned)
        .unwrap_or_else(|| r["duration"].to_string())
        .as_str()
    {
        "1" | "1.0" | "60" => 60,
        "0.5" | "30" => 30,
        _ => return None,
    };
    let lower = prompt.to_lowercase();
    let (header, rest) = lower.split_once("work hours of ")?;
    let (task, details) = rest.split_once('.')?;
    let (hours, week) = task.split_once(" on ")?;
    let hours = interval(hours)?;
    let days = week
        .replace(',', " ")
        .split_whitespace()
        .filter(|x| !matches!(*x, "either" | "or"))
        .map(str::to_owned)
        .collect::<Vec<_>>();
    if days.len() != number(&r["num_days"])? as usize
        || days.is_empty()
        || (header.contains("half an hour") && duration != 30)
        || (header.contains("one hour") && duration != 60)
    {
        return None;
    }
    let mut busy = vec![];
    let mut participants = 0;
    let mut earliest = false;
    for part in details
        .split("find a time")
        .next()?
        .split(['\n', ';', '.'])
        .map(str::trim)
    {
        if part.is_empty()
            || part.starts_with("here are the existing schedules")
            || part == "solution:"
        {
            continue;
        }
        if part.contains("entire day")
            || part.contains("whole day")
            || part.contains("whole week")
            || part.contains("entire week")
        {
            participants += 1;
        } else if part.contains(" during ") {
            participants += 1;
            let mut day = "";
            for entry in part.split_once(" on ")?.1.split(',').map(str::trim) {
                let time = if let Some((d, time)) = entry.split_once(" during ") {
                    day = d;
                    time
                } else {
                    entry
                };
                if !days.iter().any(|d| d == day) {
                    return None;
                }
                let (a, b) = interval(time)?;
                busy.push((day.to_owned(), a, b));
            }
        } else if part.contains("earlist availability") || part.contains("earliest availability") {
            earliest = true;
        } else {
            let pref = part.split_once(" on ").map_or(part, |(_, s)| s);
            let mut words = pref.split_whitespace();
            let day = words.next()?;
            if !days.iter().any(|d| d == day) {
                return None;
            }
            let (a, b) = match words.next() {
                Some("before") => (0, clock(words.next()?)?),
                Some("after") => (clock(words.next()?)?, 1440),
                None => hours,
                _ => return None,
            };
            if words.next().is_some() {
                return None;
            }
            busy.push((day.to_owned(), a, b));
        }
    }
    if participants != n {
        return None;
    }
    let names = days.iter().map(|d| (d.clone(), ())).collect();
    let (day, lo, hi) = slot(&r["golden_plan"], &names)?;
    Some((
        Plan::Calendar {
            days,
            hours,
            duration,
            busy,
            earliest,
        },
        json!([day, hhmm(lo), hhmm(hi)]),
    ))
}

fn hhmm(t: u32) -> String {
    format!("{:02}:{:02}", t / 60, t % 60)
}

impl Plan {
    fn valid(&self, a: &Value) -> Option<bool> {
        match self {
            Plan::Trip {
                stays,
                flights,
                fixed,
                days,
            } => {
                let order = trip_answer(a, stays)?;
                if order.len() != stays.len()
                    || order.iter().collect::<BTreeSet<_>>().len() != stays.len()
                {
                    return Some(false);
                }
                let mut day = 1u32;
                for (i, city) in order.iter().enumerate() {
                    let end = day.checked_add(*stays.get(city)?)?.checked_sub(1)?;
                    if (i > 0 && !flights.contains(&(order[i - 1].clone(), city.clone())))
                        || fixed
                            .get(city)
                            .is_some_and(|&(lo, hi)| day > lo || end < hi)
                    {
                        return Some(false);
                    }
                    day = end;
                }
                Some(day == *days)
            }
            Plan::Meeting {
                start,
                friends,
                travel,
                target,
            } => {
                let mut seen = BTreeSet::new();
                let (mut place, mut time) = (&start.0, start.1);
                for visit in meeting_visits(a)? {
                    let (name, a, b) = slot(&visit, friends)?;
                    let (next, lo, hi, minimum) = friends.get(&name)?;
                    let distance = if next == place {
                        0
                    } else {
                        *travel.get(place)?.get(next)?
                    };
                    if !seen.insert(name)
                        || a < time.checked_add(distance)?
                        || a < *lo
                        || b > *hi
                        || b.checked_sub(a)? < *minimum
                    {
                        return Some(false);
                    }
                    place = next;
                    time = b;
                }
                Some(seen.len() >= *target)
            }
            Plan::Calendar {
                days,
                hours,
                duration,
                busy,
                earliest,
            } => {
                let names = days.iter().map(|d| (d.clone(), ())).collect();
                let (day, start, end) = slot(a, &names)?;
                let free = |d: &str, a: u32, b: u32| {
                    !busy.iter().any(|(x, lo, hi)| d == x && a < *hi && b > *lo)
                };
                if !days.contains(&day)
                    || start < hours.0
                    || end > hours.1
                    || end.checked_sub(start)? != *duration
                    || !free(&day, start, end)
                {
                    return Some(false);
                }
                if *earliest {
                    for d in days {
                        let limit = if d == &day {
                            start
                        } else {
                            hours.1 - duration + 1
                        };
                        if (hours.0..limit).any(|a| free(d, a, a + duration)) {
                            return Some(false);
                        }
                        if d == &day {
                            break;
                        }
                    }
                }
                Some(true)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn size_boundaries() {
        for (trip, small) in [(true, 5), (false, 4)] {
            assert_eq!(size(small, trip), Some("small"));
            assert_eq!(size(small + 1, trip), Some("medium"));
            assert_eq!(size(small + 3, trip), Some("medium"));
            assert_eq!(size(small + 4, trip), Some("large"));
        }
        assert_eq!(size(2, true), None);
        assert_eq!(size(0, false), None);
    }

    #[test]
    fn a_reference_that_breaks_its_own_rules_is_dropped() {
        let row = |plan: &str| {
            json!({"num_people":"2","num_days":"1","duration":"0.5","golden_plan":plan,
            "prompt_0shot":"TASK: Meet for half an hour between the work hours of 9:00 to 17:00 on Monday.\nPat is busy on Monday during 9:00 to 10:00;\nLee is free the entire day."})
        };
        let file = "calendar_scheduling.json";
        assert!(item(file, &row("Monday, 10:00 - 10:30")).is_ok());
        assert_eq!(
            item(file, &row("Monday, 9:30 - 10:00")).unwrap_err(),
            "infeasible reference in calendar_scheduling.json"
        );
    }

    #[test]
    fn trip_checks_dates_shared_travel_days_and_directed_flights() {
        let row = json!({"num_cities":4,"cities":"Bay**Port**Hill**Vale","durations":"2**3**2**2",
            "prompt_0shot":"You plan to visit 4 European cities for 6 days in total. From day 2 to day 4, there is a show in Port. Here are the cities that have direct flights:\nBay and Port, Port and Hill, Hill and Vale, Port and Vale, from Bay to Hill.",
            "golden_plan":"**Day 1-2:** Bay.\n**Day 2:** Fly from Bay to Port.\nDay 2-4: Port. Day 4-5: Hill. Day 5-6: Vale."});
        let t = item("trip_planning.json", &row).unwrap();
        assert!(passes(&t, &json!(["Bay", "Port", "Vale", "Hill"])));
        assert!(passes(
            &t,
            &json!("Stay in Bay days 1-2; Port 2-4; Vale 4-5; Hill 5-6")
        ));
        assert!(!passes(&t, &json!("Bay 1-2; Port 2-3; Vale 3-5; Hill 5-6")));
        assert!(!passes(&t, &json!(["Vale", "Hill", "Port", "Bay"])));
        assert!(!passes(&t, &json!(["Vale", "Port", "Hill", "Bay"])));
        assert!(!passes(&t, &json!(["Bay", "Port", "Vale", "Port"])));
        assert!(!passes(&t, &json!(["Bay", "Port", "Hill"])));
        assert!(!passes(
            &t,
            &json!("Bay 1-2; Fly from Bay to Vale; Port 2-4; Vale 4-5; Hill 5-6")
        ));
    }

    #[test]
    fn meetings_check_quality_windows_duration_and_travel() {
        let row = json!({"num_people":3,"prompt_0shot":"Meet as many friends as possible.",
            "constraints":[["Home","8:00AM"],["Pat","Bay","8:30AM to 10:00AM",30],
             ["Kay","Park","9:00AM to 10:30AM",45],["Ari","Park","10:00AM to 12:00PM",30]],
            "dist_matrix":{"Home":{"Bay":40,"Park":15},"Bay":{"Park":15},"Park":{"Bay":5}},
            "golden_plan":["You start at Home at 8:00AM.","You meet Pat for 30 minutes from 8:40AM to 9:10AM.","You meet Kay for 45 minutes from 9:25AM to 10:10AM."]});
        let t = item("meeting_planning.json", &row).unwrap();
        assert!(passes(
            &t,
            &json!("Pat 8:45 to 9:15; Kay 9:30-10:15; Ari 10:15-11:00")
        ));
        assert!(passes(
            &t,
            &json!([["Kay", "09:15", "10:00"], ["Ari", "10:00", "10:30"]])
        ));
        for bad in [
            "Pat 8:40-9:10",
            "Pat 8:35-9:10; Kay 9:25-10:10",
            "Pat 8:40-9:10; Kay 9:20-10:05",
            "Pat 8:40-9:10; Kay 9:25-10:05",
            "Kay 9:15-10:00; Ari 11:40-12:10",
            "Pat 8:40-9:10; Pat 9:10-9:40",
            "Kay 9:15-10:00; Ari 9:55-10:35",
        ] {
            assert!(!passes(&t, &json!(bad)), "{bad}");
        }
    }

    #[test]
    fn calendar_checks_every_participant_preferences_and_earliest() {
        let mut r = json!({"num_people":"2","num_days":"2","duration":"0.5","golden_plan":"Tuesday, 10:00 - 10:30",
            "prompt_0shot":"TASK: Meet for half an hour between the work hours of 9:00 to 17:00 on either Monday or Tuesday.\nA is busy on Monday during 9:00 to 16:00, Tuesday during 9:30 to 10:00;\nB has meetings on Tuesday during 9:00 to 9:30;\nB can not meet on Monday after 16:00."});
        let t = item("calendar_scheduling.json", &r).unwrap();
        assert!(passes(&t, &json!("How about Tuesday at 10:15 to 10:45?")));
        for bad in [
            "Tuesday 09:00-09:30",
            "Tuesday 09:20-09:50",
            "Monday 16:30-17:00",
            "Wednesday 10:00-10:30",
            "Tuesday 10:00-11:00",
            "Tuesday 16:45-17:15",
        ] {
            assert!(!passes(&t, &json!(bad)), "{bad}");
        }
        r["prompt_0shot"] = json!(format!(
            "{} Meet at the earliest availability.",
            r["prompt_0shot"].as_str().unwrap()
        ));
        let t = item("calendar_scheduling.json", &r).unwrap();
        assert!(!passes(&t, &json!("Tuesday 10:15-10:45")));
    }
}
