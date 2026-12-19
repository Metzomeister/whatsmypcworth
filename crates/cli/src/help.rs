//! Help texts.

/// Shown for `wmpcw --help`, `wmpcw help` and a missing command.
pub const MAIN: &str = "\
wmpcw - what is this PC worth? (command-line front end of What's My PC Worth?)

USAGE
    wmpcw [options] <command> [arguments]

COMMANDS
    scan                          Read the hardware of this PC (no network).
    identify                      Turn the scan into the list of parts that are priced (no network).
    region                        Show the country found from the IP address.
    providers                     List the price platforms, or those of one country.
    search <platform> <country> <text...>
                                  Search one platform and show the candidates.
    price                         Price the whole PC: cheapest and typical price per part and in total.
    price-url <address>           Price one product page of a known platform.
    help [command]                This text, or the help of one command.

GLOBAL OPTIONS
    --cache-dir <dir>             Folder of the HTTP cache (default: the application's cache folder).
    -v, -vv, -vvv                 Log to stderr: progress, details, library internals.
    -h, --help                    Help (also after a command: wmpcw price --help).
    -V, --version                 Version.

EXIT CODES
    0  done
    1  the command failed (no network, a platform said no, bad snapshot file ...)
    2  wrong command line
    3  price: parts should have been priced but none could be

Output goes to stdout, messages and logs to stderr. Add --json to get machine-readable output.
The cache is reused; nothing is asked from a platform twice within its cache lifetime.
";

const SCAN: &str = "\
USAGE: wmpcw scan [--json]

Reads the hardware of this PC (CPU, mainboard, memory modules, graphics, drives, add-in cards,
internal USB devices). Takes a few milliseconds, needs no administrator rights, uses no network.
--json prints the complete snapshot; it can be saved and used later with --snapshot.
";

const IDENTIFY: &str = "\
USAGE: wmpcw identify [--snapshot <file.json>] [--queries] [--json]

Turns a hardware scan (or a saved snapshot) into the parts that are priced: names cleaned up,
identical modules and drives grouped, built-in graphics and onboard devices marked as not priced.
--queries  also shows the searches that would be tried on a platform for each part.
--json     prints the parts as JSON.
";

const REGION: &str = "\
USAGE: wmpcw region [--json]

Finds the country of this PC's public IP address (a few key-less web services; the address itself is
neither stored nor logged), falling back to the Windows region setting.
";

const PROVIDERS: &str = "\
USAGE: wmpcw providers [--country XX] [--json]

Without --country: every price platform the application knows, with the countries it serves.
With --country: the platforms used for that country, most preferred first, including the fallback
markets whose prices would be converted.
";

const SEARCH: &str = "\
USAGE: wmpcw search <platform> <country> <text...> [--kind <kind>] [--json]

Asks one platform (see 'wmpcw providers') for products matching the text and prints the first
candidates with the application's own match score.
--kind  part category the platform may narrow the search to: auto (default, guessed from the text),
        cpu, gpu, motherboard, memory, storage, psu, cooler, optical, network, sound, expansion, fan, other.
Example: wmpcw search geizhals DE Ryzen 5 5600X
";

const PRICE: &str = "\
USAGE: wmpcw price [--country XX] [--date YYYY-MM-DD] [--snapshot <file.json>] [--json] [--refresh]

Prices every part of this PC (or of a saved snapshot) on the platforms of a country and adds it up.
--country   the country to price for (default: from the IP address)
--date      prices of a day in the past (default: today). Platforms with their own history are exact,
            web archive copies can be days away (the table says so), converted prices are estimates.
--snapshot  use a saved scan ('wmpcw scan --json > pc.json') instead of scanning
--refresh   ignore cached answers and ask the platforms again (use sparingly)
--json      machine-readable result
The table lists the cheapest and the typical price of one piece; the totals count the quantities.
";

const PRICE_URL: &str = "\
USAGE: wmpcw price-url <address> [--date YYYY-MM-DD] [--json]

Prices one product page of a known platform, for example a Geizhals product address. Shows the
cheapest and typical price, where it comes from, and the offers. With --date: the price of that day.
";

/// The help for one command (`None` for an unknown command).
pub fn for_command(name: &str) -> Option<&'static str> {
    Some(match name {
        "scan" => SCAN,
        "identify" => IDENTIFY,
        "region" => REGION,
        "providers" => PROVIDERS,
        "search" => SEARCH,
        "price" => PRICE,
        "price-url" => PRICE_URL,
        "help" => MAIN,
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_listed_command_has_help() {
        for name in ["scan", "identify", "region", "providers", "search", "price", "price-url"] {
            assert!(MAIN.contains(name), "{name} missing in the main help");
            assert!(for_command(name).is_some_and(|h| h.contains("USAGE")), "{name}");
        }
        assert!(for_command("nope").is_none());
    }
}
