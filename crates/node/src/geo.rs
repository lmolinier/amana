//! Naming a position: the nearest city, and its country, from a list that is part of the node
//! (GeoNames, cities of 15000 people and more, CC BY 4.0; see `data/make-geo.py`). Nothing is asked
//! of any service: where a picture was taken stays on the node.

use std::{collections::HashMap, sync::LazyLock};

/// A city of the list.
pub struct City {
    pub name: String,
    pub lat: f32,
    pub lon: f32,
    /// ISO 3166 country code.
    pub cc: String,
    pub population: u32,
    /// Other names (folded, `_` between the words, a space between the names): "londres" for London.
    pub aliases: String,
}

struct Data {
    cities: Vec<City>,
    countries: HashMap<String, (String, String)>,
}

/// The version of the list: raise it when `data/geo.tsv` changes, so that the records made from
/// the older one are made again.
pub const VERSION: u32 = 1;
/// A picture further than this from any city is not given one.
const NEAREST_KM: f32 = 60.0;
/// A city of at least this many people is given too, if one is that close: "Paris" for a picture
/// taken in a suburb.
const BIG: u32 = 100_000;
const BIG_KM: f32 = 45.0;

static DATA: LazyLock<Data> = LazyLock::new(|| {
    let mut cities = Vec::new();
    let mut countries = HashMap::new();
    for line in include_str!("../data/geo.tsv").lines() {
        let f: Vec<&str> = line.split('\t').collect();
        match f.as_slice() {
            ["C", cc, en, fr] => {
                countries.insert((*cc).to_string(), ((*en).to_string(), (*fr).to_string()));
            }
            ["P", name, lat, lon, cc, pop, aliases] => cities.push(City {
                name: (*name).to_string(),
                lat: lat.parse().unwrap_or(0.0),
                lon: lon.parse().unwrap_or(0.0),
                cc: (*cc).to_string(),
                population: pop.parse().unwrap_or(0),
                aliases: aliases.replace('_', " "),
            }),
            _ => {}
        }
    }
    Data { cities, countries }
});

/// Distance in kilometres, close enough for a few tens of them.
fn km(lat: f32, lon: f32, c: &City) -> f32 {
    let dy = (c.lat - lat) * 111.2;
    let dx = (c.lon - lon).rem_euclid(360.0);
    let dx = dx.min(360.0 - dx) * 111.2 * lat.to_radians().cos();
    (dx * dx + dy * dy).sqrt()
}

/// The city nearest to a position, and the biggest nearby one when it is another.
pub fn near(lat: f64, lon: f64) -> Option<(&'static City, Option<&'static City>)> {
    let (lat, lon) = (lat as f32, lon as f32);
    let mut nearest: Option<(f32, &City)> = None;
    let mut big: Option<(f32, &City)> = None;
    for c in &DATA.cities {
        // Cheap rejection before the cosine: most cities are far.
        if (c.lat - lat).abs() > 0.6 {
            continue;
        }
        let d = km(lat, lon, c);
        if d <= NEAREST_KM && nearest.is_none_or(|(best, _)| d < best) {
            nearest = Some((d, c));
        }
        if d <= BIG_KM && c.population >= BIG && big.is_none_or(|(best, _)| d < best) {
            big = Some((d, c));
        }
    }
    let nearest = nearest?.1;
    let big = big.map(|b| b.1).filter(|b| !std::ptr::eq(*b, nearest));
    Some((nearest, big))
}

/// A country, in English and in French.
pub fn country(cc: &str) -> Option<(&'static str, &'static str)> {
    DATA.countries
        .get(cc)
        .map(|(en, fr)| (en.as_str(), fr.as_str()))
}

/// The other names of a city of the list (see [`City::aliases`]), empty if it has none.
pub fn aliases(name: &str, cc: &str) -> &'static str {
    DATA.cities
        .iter()
        .find(|c| c.name == name && c.cc == cc)
        .map_or("", |c| c.aliases.as_str())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_position_in_paris_is_paris_in_france() {
        let (city, _) = near(48.8566, 2.3522).unwrap();
        assert_eq!((city.name.as_str(), city.cc.as_str()), ("Paris", "FR"));
        assert_eq!(country("FR"), Some(("France", "France")));
        assert_eq!(country("TN").unwrap().1, "Tunisie");
    }

    #[test]
    fn a_suburb_is_given_its_big_neighbour_too() {
        // Montrouge, just south of Paris.
        let (city, big) = near(48.8156, 2.3194).unwrap();
        assert_ne!(city.name, "Paris");
        assert_eq!(big.map(|b| b.name.as_str()), Some("Paris"));
    }

    #[test]
    fn the_middle_of_the_ocean_has_no_city_and_the_dateline_is_crossed() {
        assert!(near(0.0, -30.0).is_none());
        // Near Suva (Fiji), either side of 180°.
        assert!(near(-18.14, 178.44).is_some());
    }

    #[test]
    fn big_cities_answer_to_their_other_names() {
        assert!(aliases("London", "GB").split(' ').any(|a| a == "londres"));
        assert_eq!(aliases("Nowhereville", "FR"), "");
    }
}
