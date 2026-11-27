//! Built-in notes on the common releases: what each one is, why it matters for gold, how much the
//! market usually moves on it, and which way a higher figure points for the currency. Matched on
//! the event title (Forex Factory's wording), for any currency.
//!
//! The notes describe the usual first reaction; they are background reading, not trade signals.

use super::Event;

pub struct Info {
    /// What the release is.
    pub what: &'static str,
    /// Why gold traders watch it.
    pub gold: &'static str,
    /// How much the market usually moves on it.
    pub volatility: &'static str,
}

/// Whether a higher figure than forecast is better for the currency; None when it has no
/// direction (speeches, minutes) or we do not know it.
pub fn higher_is_better(title: &str) -> Option<bool> {
    let t = title.to_ascii_lowercase();
    if t.contains("speaks")
        || t.contains("testifies")
        || t.contains("minutes")
        || t.contains("statement")
        || t.contains("press conference")
        || t.contains("auction")
        || t.contains("holiday")
    {
        return None;
    }
    // more people out of work, more stock piling up, a wider deficit: worse for the currency
    if t.contains("unemployment")
        || t.contains("claimant count")
        || t.contains("jobless")
        || t.contains("crude oil inventories")
        || t.contains("natural gas storage")
    {
        return Some(false);
    }
    Some(true)
}

const NFP: Info = Info {
    what: "Non-Farm Payrolls: jobs added outside farming in the past month, from the US Bureau of Labor Statistics' monthly jobs report (first Friday of the month, with the unemployment rate and wages).",
    gold: "The strongest single read on the US economy. Strong hiring keeps the Fed cautious about cutting rates, which lifts the dollar and yields and usually pressures gold; weak hiring does the opposite.",
    volatility: "Very high. Gold often moves sharply within seconds and can reverse in the first minutes; spreads widen around the release.",
};

const UNEMPLOYMENT_RATE: Info = Info {
    what: "The share of the labour force without a job and looking for one (in the US, part of the monthly jobs report).",
    gold: "A rising rate points to a cooling economy and more rate cuts, usually supportive for gold through a weaker dollar and lower yields.",
    volatility: "High in the US (released with payrolls); moderate elsewhere.",
};

const CLAIMS: Info = Info {
    what: "Initial jobless claims: Americans filing for unemployment benefits for the first time in the past week (every Thursday).",
    gold: "The most timely read on layoffs. More claims than expected hint at a softer job market, usually mildly supportive for gold.",
    volatility: "Moderate. A big miss moves gold, a small one is usually absorbed quickly.",
};

const EMPLOYMENT: Info = Info {
    what: "The change in the number of people employed (ADP private payrolls in the US, the labour force survey elsewhere).",
    gold: "A read on labour demand. For the US, a strong ADP figure can lift the dollar ahead of payrolls; for other currencies the gold link is indirect, through the dollar.",
    volatility: "Moderate.",
};

const WAGES: Info = Info {
    what: "Growth in average hourly or weekly earnings.",
    gold: "Fast wage growth keeps services inflation sticky and central banks hawkish: for the US, usually negative for gold.",
    volatility: "High in the US (released with payrolls); moderate elsewhere.",
};

const CPI: Info = Info {
    what: "Consumer Price Index: the change in prices paid by households, the headline inflation measure. Core CPI leaves out food and energy.",
    gold: "Hotter US inflation means higher-for-longer rates, a firmer dollar and higher real yields, usually a headwind for gold in the first reaction. Softer inflation usually helps gold.",
    volatility: "Very high for the US; high for the other major economies' own currency.",
};

const PCE: Info = Info {
    what: "Personal Consumption Expenditures price index: the Fed's preferred inflation gauge (core PCE leaves out food and energy).",
    gold: "Hotter PCE supports the case for higher rates, usually weighing on gold; it is often well anticipated after CPI and PPI.",
    volatility: "Moderate to high.",
};

const PPI: Info = Info {
    what: "Producer Price Index: the change in prices received by producers, an early signal for consumer inflation.",
    gold: "Hotter producer prices hint at hotter consumer inflation later, usually a small headwind for gold.",
    volatility: "Moderate.",
};

const INFLATION_EXPECTATIONS: Info = Info {
    what: "What households, businesses or economists expect inflation to be over the coming year(s).",
    gold: "Rising expectations worry central banks (hawkish) but also lift demand for inflation hedges; the rate-path effect usually dominates the first reaction.",
    volatility: "Low to moderate; higher when the University of Michigan figures surprise.",
};

const FOMC: Info = Info {
    what: "The Federal Reserve's rate decision, statement, dot plot (quarterly) and the Chair's press conference.",
    gold: "The main driver of US real yields and the dollar. A hawkish tilt (fewer cuts, higher dots) usually pressures gold; a dovish one supports it. The press conference often moves gold more than the decision.",
    volatility: "Very high, often in two waves: the statement, then the press conference half an hour later.",
};

const FOMC_MINUTES: Info = Info {
    what: "The detailed record of the Fed's last policy meeting, published three weeks after it.",
    gold: "Shows how many officials lean toward cutting or holding. A more hawkish tone than expected usually weighs on gold.",
    volatility: "Moderate; larger when the meeting was close.",
};

const RATE_DECISION: Info = Info {
    what: "The central bank's policy interest rate decision and statement.",
    gold: "For the Fed, the main driver of the dollar and gold. For other central banks the gold effect is mostly indirect: a hawkish surprise lifts that currency against the dollar.",
    volatility: "High for its own currency; very high for the US.",
};

const FED_SPEAKER: Info = Info {
    what: "A public speech or testimony by a Federal Reserve official.",
    gold: "Hints about the next rate moves can shift rate expectations; the Chair matters most, voters more than non-voters. Hawkish remarks usually weigh on gold, dovish ones support it.",
    volatility: "From none to high, depending on who speaks and whether policy comes up.",
};

const CB_SPEAKER: Info = Info {
    what: "A public speech by a central bank official.",
    gold: "Can move that currency if it changes rate expectations; the effect on gold is indirect, through the dollar.",
    volatility: "Low to moderate, unless policy hints surprise.",
};

const GDP: Info = Info {
    what: "Gross Domestic Product: the total output of the economy, annualised quarter on quarter in the US (advance, second and final estimates).",
    gold: "Strong US growth supports the dollar and yields, usually a small headwind for gold; a contraction raises recession and rate-cut bets.",
    volatility: "High for the advance US estimate; lower for revisions.",
};

const PMI: Info = Info {
    what: "Purchasing Managers' Index: a survey of business conditions. Above 50 means expansion, below 50 contraction (ISM in the US, S&P Global elsewhere).",
    gold: "An early read on growth and on prices paid. A strong US ISM usually lifts the dollar and weighs on gold.",
    volatility: "Moderate to high for the US ISM; moderate for the flash PMIs.",
};

const RETAIL_SALES: Info = Info {
    what: "The change in the value of sales at retailers: a direct read on consumer spending. Core leaves out autos.",
    gold: "Strong US spending supports growth and keeps rates high, usually a headwind for gold; weak spending supports gold.",
    volatility: "High for the US.",
};

const SENTIMENT: Info = Info {
    what: "A survey of consumers' view of their finances and the economy (University of Michigan, Conference Board).",
    gold: "A read on future spending; the University of Michigan survey also carries inflation expectations, which the market watches closely.",
    volatility: "Low to moderate.",
};

const JOLTS: Info = Info {
    what: "JOLTS job openings: the number of open positions in the US.",
    gold: "Fewer openings point to a cooling labour market, usually mildly supportive for gold.",
    volatility: "Moderate.",
};

const REGIONAL: Info = Info {
    what: "A regional Federal Reserve manufacturing survey (Philadelphia, New York Empire State, Richmond, Kansas City).",
    gold: "An early hint at the national ISM; the gold reaction is usually small.",
    volatility: "Low to moderate.",
};

const DURABLES: Info = Info {
    what: "Durable Goods Orders: new orders for goods meant to last three years or more (aircraft, machinery).",
    gold: "A read on business investment; the headline swings with aircraft orders, so the core figure matters more.",
    volatility: "Moderate.",
};

const HOUSING: Info = Info {
    what: "A housing market release (starts, permits, home sales or prices).",
    gold: "Shows how high rates weigh on housing; the gold reaction is usually small.",
    volatility: "Low.",
};

const TRADE: Info = Info {
    what: "The trade balance: exports minus imports of goods and services.",
    gold: "Mostly matters for the currency of the country releasing it; little direct effect on gold.",
    volatility: "Low.",
};

const OIL: Info = Info {
    what: "US crude oil inventories (EIA weekly report).",
    gold: "Moves oil prices; oil feeds inflation expectations, so a large surprise can nudge gold.",
    volatility: "Low for gold.",
};

/// The built-in note for a release, by its title (and currency, for the Fed).
pub fn about(title: &str, country: &str) -> Option<&'static Info> {
    let t = title.to_ascii_lowercase();
    let has = |k: &str| t.contains(k);
    let usd = country == "USD";
    Some(if has("non-farm") || has("nonfarm") {
        &NFP
    } else if has("unemployment claims") || has("jobless claims") {
        &CLAIMS
    } else if has("unemployment rate") || has("claimant count") {
        &UNEMPLOYMENT_RATE
    } else if has("earnings") || has("wage") {
        &WAGES
    } else if has("employment change") || has("adp") {
        &EMPLOYMENT
    } else if has("inflation expectations") {
        &INFLATION_EXPECTATIONS
    } else if has("pce") {
        &PCE
    } else if has("cpi") || has("consumer price") || t == "inflation rate" {
        &CPI
    } else if has("ppi") || has("producer price") {
        &PPI
    } else if has("fomc") && has("minutes") {
        &FOMC_MINUTES
    } else if usd && (has("federal funds rate") || has("fomc")) {
        &FOMC
    } else if has("speaks") || has("testifies") || has("press conference") {
        let fed =
            usd && (has("fed") || has("fomc") || has("powell") || has("warsh") || has("treasury"));
        if fed { &FED_SPEAKER } else { &CB_SPEAKER }
    } else if has("rate decision")
        || has("cash rate")
        || has("bank rate")
        || has("refinancing rate")
        || has("policy rate")
        || has("overnight rate")
        || has("interest rate")
        || has("monetary policy")
        || has("rate statement")
    {
        &RATE_DECISION
    } else if has("gdp") {
        &GDP
    } else if has("pmi") || has("ism ") {
        &PMI
    } else if has("retail sales") {
        &RETAIL_SALES
    } else if has("sentiment") || has("confidence") {
        &SENTIMENT
    } else if has("jolts") {
        &JOLTS
    } else if has("philly fed") || has("empire state") || has("richmond") || has("kansas city") {
        &REGIONAL
    } else if has("durable goods") {
        &DURABLES
    } else if has("housing") || has("building permits") || has("home sales") || has("hpi") {
        &HOUSING
    } else if has("trade balance") {
        &TRADE
    } else if has("crude oil") {
        &OIL
    } else {
        return None;
    })
}

/// One plain line on what a released figure usually means for the currency and gold; None until
/// the actual is out.
pub fn reading(event: &Event) -> Option<String> {
    if event.actual.is_empty() {
        return None;
    }
    let cur = event.country.as_str();
    Some(match (event.surprise, cur == "USD") {
        (1, true) => "Better than forecast for USD: usually lifts the dollar and weighs on gold.".to_owned(),
        (-1, true) => "Worse than forecast for USD: usually weighs on the dollar and supports gold.".to_owned(),
        (1, false) => format!("Better than forecast for {cur}: gold moves mostly through the dollar, so little direct effect."),
        (-1, false) => format!("Worse than forecast for {cur}: gold moves mostly through the dollar, so little direct effect."),
        _ if event.forecast.is_empty() => "No forecast to compare with: the reaction depends on the previous figure and the details.".to_owned(),
        _ => format!("In line with the forecast: little surprise for {cur}, gold's reaction is usually limited."),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_common_titles() {
        let what = |title: &str, cur: &str| about(title, cur).map(|i| i.what);
        assert_eq!(what("Non-Farm Employment Change", "USD"), Some(NFP.what));
        assert_eq!(what("Unemployment Claims", "USD"), Some(CLAIMS.what));
        assert_eq!(what("Core CPI m/m", "USD"), Some(CPI.what));
        assert_eq!(what("Core PCE Price Index m/m", "USD"), Some(PCE.what));
        assert_eq!(what("FOMC Meeting Minutes", "USD"), Some(FOMC_MINUTES.what));
        assert_eq!(what("Federal Funds Rate", "USD"), Some(FOMC.what));
        assert_eq!(what("FOMC Press Conference", "USD"), Some(FOMC.what));
        assert_eq!(what("Official Bank Rate", "GBP"), Some(RATE_DECISION.what));
        assert_eq!(
            what("Fed Chairman Warsh Speaks", "USD"),
            Some(FED_SPEAKER.what)
        );
        assert_eq!(
            what("ECB President Lagarde Speaks", "EUR"),
            Some(CB_SPEAKER.what)
        );
        assert_eq!(
            what("Revised UoM Consumer Sentiment", "USD"),
            Some(SENTIMENT.what)
        );
        assert_eq!(
            what("Revised UoM Inflation Expectations", "USD"),
            Some(INFLATION_EXPECTATIONS.what)
        );
        assert_eq!(what("ISM Manufacturing PMI", "USD"), Some(PMI.what));
        assert_eq!(what("Average Earnings Index 3m/y", "GBP"), Some(WAGES.what));
        assert_eq!(
            what("Philly Fed Manufacturing Index", "USD"),
            Some(REGIONAL.what)
        );
        assert!(what("Bank Holiday", "JPY").is_none());
    }

    #[test]
    fn directions() {
        assert_eq!(higher_is_better("Unemployment Rate"), Some(false));
        assert_eq!(higher_is_better("CPI y/y"), Some(true));
        assert_eq!(higher_is_better("BOE Gov Bailey Speaks"), None);
    }
}
