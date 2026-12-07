//! What each column is: a measure to summarize, a category to group by, a
//! date, an identifier, a code… judged from its values first and its name
//! second.

use super::fmt;
use super::parse::{self, PATTERNS, Pattern, Shape};
use super::read::Col;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Empty,
    /// One value in every row.
    Constant,
    /// Tells rows apart: ids, order numbers, registration numbers.
    Id,
    /// E-mails, CPFs, phones…
    Code(Pattern),
    /// A quantity to summarize: prices, totals, temperatures.
    Measure,
    /// Small whole numbers: bedrooms, children, ratings from 1 to 5.
    Discrete,
    Year,
    /// Latitude or longitude.
    Geo,
    Bool,
    Category,
    Date,
    /// Names and free text.
    Text,
    /// Several answers in one cell, from a short list: "Instagram, WhatsApp".
    Choices,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Role::Empty => "vazia",
            Role::Constant => "constante",
            Role::Id => "identificador",
            Role::Code(p) => p.label(),
            Role::Measure => "número",
            Role::Discrete => "inteiro",
            Role::Year => "ano",
            Role::Geo => "coordenada",
            Role::Bool => "sim/não",
            Role::Category => "categoria",
            Role::Date => "data",
            Role::Text => "texto",
            Role::Choices => "várias opções",
        }
    }

    /// Good to group rows by.
    pub fn groups(self) -> bool {
        matches!(self, Role::Category | Role::Discrete | Role::Year | Role::Bool)
    }
}

pub struct Info {
    pub role: Role,
    /// Name split into folded words.
    pub words: Vec<String>,
    pub money: Option<&'static str>,
    pub pct: bool,
    /// Summing it means something (totals, quantities), unlike prices or ages.
    pub additive: bool,
    /// Multiplier the name declares ("pib_mil_reais": 1000).
    pub scale: f64,
    pub unit: Option<String>,
    pub has_time: bool,
    pub time_only: bool,
    /// Truth of each dictionary entry, for [`Role::Bool`].
    pub truth: Vec<Option<bool>>,
    /// Dates that came as numbers: "serial do Excel", "timestamp Unix".
    pub converted: Option<&'static str>,
    /// How useful it is to group by (higher is better).
    pub interest: f32,
    /// A rating like 1–5 or 0–10 ("satisfação", "nota_avaliacao").
    pub rating: bool,
    /// A length of time: seconds in one unit of the column ("espera_seg": 1,
    /// "tempo_h": 3600, "00:04:31" read as seconds: 1).
    pub duration: Option<f64>,
    /// Something about how the values were read, for the problems list.
    pub remark: Option<String>,
    /// For [`Role::Choices`]: the separator, and each option with the rows
    /// that picked it, most picked first.
    pub choices: Option<(&'static str, Vec<(String, u32)>)>,
}

impl Info {
    pub fn kind(&self) -> &'static str {
        match self.role {
            Role::Measure if self.duration.is_some() => "duração",
            Role::Measure if self.money.is_some() => "dinheiro",
            Role::Measure if self.pct => "percentual",
            Role::Discrete if self.rating => "nota",
            r => r.label(),
        }
    }
}

pub fn words(name: &str) -> Vec<String> {
    let mut key = String::new();
    parse::fold_key(name, &mut key);
    key.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).map(str::to_string).collect()
}

pub fn has(words: &[String], list: &[&str]) -> bool {
    words.iter().any(|w| list.contains(&w.as_str()))
}

pub fn has_prefix(words: &[String], list: &[&str]) -> bool {
    words.iter().any(|w| list.iter().any(|p| w.starts_with(p)))
}

const ID_WORDS: [&str; 16] =
    ["id", "codigo", "cod", "code", "matricula", "sku", "uuid", "guid", "cpf", "cnpj", "protocolo", "ticket", "chave", "key", "registro", "rg"];
const DATE_WORDS: [&str; 18] = [
    "data", "date", "dt", "dia", "quando", "timestamp", "ts", "created", "updated", "criado", "atualizado", "emissao",
    "vencimento", "nascimento", "admissao", "hora", "datetime", "time",
];
const YEAR_WORDS: [&str; 6] = ["ano", "year", "exercicio", "safra", "temporada", "competencia"];
pub const GROUP_WORDS: [&str; 44] = [
    "cidade", "city", "estado", "uf", "state", "regiao", "region", "pais", "country", "categoria", "category", "tipo",
    "type", "status", "situacao", "departamento", "depto", "setor", "produto", "product", "canal", "channel",
    "vendedor", "atendente", "prioridade", "cargo", "segmento", "plano", "plan", "marca", "fornecedor", "loja", "filial",
    "centro", "stage", "etapa", "fase", "phase", "estagio", "funil", "origem", "source", "responsavel", "owner",
];
const ADDITIVE: [&str; 38] = [
    "total", "valor", "receita", "receitas", "faturamento", "venda", "vendas", "quantidade", "qtd", "qtde", "quantity",
    "qty", "amount", "revenue", "sales", "custo", "cost", "despesa", "despesas", "pagamento", "pago", "pib",
    "populacao", "population", "bytes", "volume", "peso", "estoque", "lucro", "resultado", "realizado", "orcado", "previsto",
    "meta", "vendido", "executado", "gasto", "gastos",
];
/// Names of shares that may come as fractions (0,25 for 25%).
const SHARE_WORDS: [&str; 21] = [
    "margem", "margin", "taxa", "rate", "percentual", "pct", "percent", "porcentagem", "conversao", "participacao",
    "share", "desconto", "discount", "comissao", "aliquota", "crescimento", "variacao", "growth", "probabilidade",
    "probability", "chance",
];
const DURATION_WORDS: [&str; 10] = ["durac", "duration", "tempo", "espera", "tma", "tme", "permanenc", "conversa", "atendimento", "elapsed"];
const PHONE_WORDS: [&str; 8] = ["telefone", "fone", "celular", "whatsapp", "phone", "tel", "mobile", "contato"];
const CEP_WORDS: [&str; 5] = ["cep", "zip", "zipcode", "postal", "postcode"];
const RATING_WORDS: [&str; 10] = ["satisf", "avali", "nota", "rating", "score", "estrela", "star", "csat", "classifica", "review"];
pub const NOT_ADDITIVE: [&str; 34] = [
    "preco", "price", "unit", "unitario", "unitaria", "media", "medio", "avg", "mean", "idade", "age", "nota", "score",
    "taxa", "rate", "pct", "percent", "percentual", "porcentagem", "temperatura", "temp", "umidade", "idh", "saldo",
    "bateria", "indice", "index", "margem", "desconto", "tempo", "ms", "duracao", "satisfacao", "area",
];

fn money_from_name(name: &str, words: &[String]) -> Option<&'static str> {
    if name.contains("R$") || has(words, &["reais", "brl"]) {
        Some("R$")
    } else if name.contains("US$") || has(words, &["usd", "dolar", "dolares"]) {
        Some("US$")
    } else {
        None
    }
}

fn finite(v: &[f64]) -> Vec<f64> {
    v.iter().copied().filter(|x| x.is_finite()).collect()
}

/// Gives `col` a role. May fill `col.date` from numbers (Excel serials,
/// Unix time) when the name says it is a date.
pub fn assign(col: &mut Col, rows: usize) -> Info {
    let words = words(&col.name);
    let mut info = Info {
        role: Role::Text,
        words,
        money: None,
        pct: false,
        additive: false,
        scale: 1.0,
        unit: None,
        has_time: false,
        time_only: false,
        truth: Vec::new(),
        converted: None,
        interest: 0.0,
        rating: false,
        duration: None,
        remark: None,
        choices: None,
    };
    let nonnull = col.nonnull();
    if nonnull == 0 {
        info.role = Role::Empty;
        return info;
    }
    let share = |n: u32| n as f64 / nonnull as f64;
    let distinct = col.distinct();
    let w = &info.words;

    // A column of ticks: "x" where it applies, blank elsewhere.
    if distinct == 1 && col.nulls > 0 {
        let key = col.dict[0].key.as_str();
        if matches!(key, "x" | "sim" | "s" | "ok" | "yes" | "true" | "1" | "✓" | "✔") {
            info.role = Role::Bool;
            info.truth = vec![Some(true)];
            return info;
        }
    }
    if distinct == 1 {
        info.role = Role::Constant;
        return info;
    }

    let dates = col.date_ok + col.date_invalid.total();
    if col.has_dates() && share(dates) >= 0.8 && !(col.has_nums() && col.num_ok >= col.date_ok) {
        info.role = Role::Date;
        info.has_time = col.date_time as f64 >= col.date_ok as f64 * 0.5;
        info.time_only = col.shapes[Shape::Time.index()] as f64 >= col.date_ok as f64 * 0.8;
        if info.time_only && has_prefix(w, &DURATION_WORDS) {
            to_duration(col, &mut info);
        }
        return info;
    }

    // Booleans: every value a yes or a no word, and both present.
    if distinct <= 6 {
        let truth: Vec<Option<bool>> = col
            .dict
            .iter()
            .map(|e| {
                parse::bool_word(&e.key).or(if has(w, &["ativo", "flag", "is", "tem", "possui", "pago"]) || w.first().is_some_and(|f| f == "is") {
                    match e.key.as_str() {
                        "1" => Some(true),
                        "0" => Some(false),
                        _ => None,
                    }
                } else {
                    None
                })
            })
            .collect();
        let covered: u32 = col.dict.iter().zip(&truth).filter(|(_, t)| t.is_some()).map(|(e, _)| e.count).sum();
        let both = truth.contains(&Some(true)) && truth.contains(&Some(false));
        if both && share(covered) >= 0.95 {
            info.role = Role::Bool;
            info.truth = truth;
            return info;
        }
    }

    if col.has_nums() && share(col.num_ok) >= 0.8 {
        let vals = finite(&col.num);
        let (min, max) = vals.iter().fold((f64::MAX, f64::MIN), |(a, b), &x| (a.min(x), b.max(x)));
        let ints = col.ints == col.num_ok;
        // Distinct numbers: "3" and "3 quartos" are one.
        let nd = {
            let mut seen = std::collections::HashSet::new();
            for x in &vals {
                if seen.len() > 1000 {
                    break;
                }
                seen.insert(x.to_bits());
            }
            seen.len()
        };
        info.money = col.money.top(1).first().filter(|(_, n)| *n * 3 >= col.num_ok).map(|(m, _)| match m.as_str() {
            "R$" => "R$",
            "€" => "€",
            "£" => "£",
            _ => "US$",
        });
        info.money = info.money.or_else(|| money_from_name(&col.name, w));
        info.pct = share(col.num_pct) >= 0.5 || col.name.contains('%') || has(w, &["pct", "percent", "percentual", "porcentagem"]);
        // Accounting style ("(1.234,56)" for negatives) writes zero as "-".
        if col.parens > 0 && !col.dash_bits.is_empty() {
            let dashes = col.null_words.take("-") + col.null_words.take("–");
            for i in 0..col.num.len() {
                if col.had_dash(i) {
                    col.num[i] = 0.0;
                }
            }
            col.nulls -= dashes;
            col.filled += dashes;
            col.num_ok += dashes;
            info.remark = Some(format!(
                "{} só com \"-\" {} como zero, como no formato contábil.",
                if dashes == 1 { "1 célula".to_string() } else { format!("{} células", crate::util::fmt_int(dashes as usize)) },
                if dashes == 1 { "lida" } else { "lidas" }
            ));
        }
        // "10%" in some cells and "0,1" in others: one share written two ways.
        if col.num_pct > 0 && col.num_pct < col.num_ok && share(col.num_pct) >= 0.3 {
            let (mut frac_max, mut pct_max, mut plain) = (0.0f64, 0.0f64, 0usize);
            for (i, v) in col.num.iter().enumerate().filter(|(_, v)| v.is_finite()) {
                if col.had_pct(i) {
                    pct_max = pct_max.max(v.abs());
                } else {
                    frac_max = frac_max.max(v.abs());
                    plain += 1;
                }
            }
            if frac_max <= 1.0 && pct_max > 1.0 {
                for i in 0..col.num.len() {
                    if col.num[i].is_finite() && !col.had_pct(i) {
                        col.num[i] *= 100.0;
                    }
                }
                info.pct = true;
                info.remark = Some(format!(
                    "{} como fração (0,1) e o resto com % (10%); todos lidos como percentual.",
                    if plain == 1 { "1 valor escrito".to_string() } else { format!("{} valores escritos", crate::util::fmt_int(plain)) }
                ));
            }
        }
        if let Some((u, n)) = col.units.top(1).into_iter().next()
            && n * 50 >= col.num_ok
        {
            info.unit = Some(u);
        }
        info.scale = if has(w, &["centavos", "cents"]) {
            info.money = info.money.or(Some(if has(w, &["cents"]) { "US$" } else { "R$" }));
            0.01
        } else if has(w, &["mil", "milhares", "thousands"]) {
            1e3
        } else if has(w, &["milhoes", "millions"]) {
            1e6
        } else if has(w, &["bilhoes", "billions"]) {
            1e9
        } else {
            1.0
        };
        // Shares written as fractions: "margem" 0,25 is 25%.
        if !info.pct && info.money.is_none() && !ints && has_prefix(w, &SHARE_WORDS) && min >= -1.5 && max <= 1.5 {
            info.pct = true;
            info.scale = 100.0;
        }
        info.additive = has(w, &ADDITIVE) && !has(w, &NOT_ADDITIVE) && !info.pct;

        // A unit of time at the end of the name: "espera_seg", "tempo_h".
        // Alone, "h" or "s" is more likely a column letter than a unit.
        if info.money.is_none() && !info.pct {
            let last = w.last().map_or("", String::as_str);
            let spelled = matches!(last, "segundos" | "seconds" | "minutos" | "minutes" | "horas" | "hours");
            info.duration = match last {
                "s" | "seg" | "segs" | "segundos" | "sec" | "secs" | "seconds" => Some(1.0),
                "min" | "mins" | "minutos" | "minutes" => Some(60.0),
                "h" | "hr" | "hrs" | "horas" | "hours" => Some(3600.0),
                "dias" | "days" => Some(86_400.0),
                _ => None,
            }
            .filter(|_| w.len() > 1 || spelled);
        }
        if has(w, &PHONE_WORDS) && ints && col.digits_min >= 8 {
            info.role = Role::Code(Pattern::Phone);
            return info;
        }
        if has(w, &CEP_WORDS) && ints && col.digits_max <= 8 {
            info.role = Role::Code(Pattern::Cep);
            return info;
        }
        if has(w, &["lat", "latitude", "lon", "lng", "long", "longitude"]) && min >= -180.0 && max <= 180.0 {
            info.role = Role::Geo;
            return info;
        }
        if has(w, &DATE_WORDS) && info.money.is_none() {
            let excel = parse_serial(min, max, 20_000.0, 80_000.0);
            let unix = parse_serial(min, max, 9.0e8, 2.2e9);
            let unix_ms = parse_serial(min, max, 9.0e11, 2.2e12);
            let base = util_excel_epoch();
            let conv: Option<(&'static str, Box<dyn Fn(f64) -> f64>)> = if excel {
                Some(("serial do Excel", Box::new(move |v| base + v)))
            } else if unix {
                Some(("timestamp Unix", Box::new(|v| fmt::unix_epoch() + v / 86_400.0)))
            } else if unix_ms {
                Some(("timestamp Unix em ms", Box::new(|v| fmt::unix_epoch() + v / 86_400_000.0)))
            } else {
                None
            };
            if let Some((what, f)) = conv {
                col.date = col.num.iter().map(|&v| if v.is_finite() { f(v) } else { f64::NAN }).collect();
                col.date_ok = col.num_ok;
                info.role = Role::Date;
                info.converted = Some(what);
                info.has_time = col.date.iter().any(|d| d.is_finite() && d.fract() != 0.0);
                return info;
            }
        }
        let leading = col.leading_zero * 20 >= nonnull;
        let fixed = col.digits_min == col.digits_max && col.digits_min >= 6;
        let sequential = distinct == nonnull as usize && max - min + 1.0 <= nonnull as f64 * 1.5;
        let unique = distinct * 10 >= nonnull as usize * 8;
        if col.patterns[Pattern::Cpf.index()] as f64 >= nonnull as f64 * 0.6 {
            info.role = Role::Code(Pattern::Cpf);
            return info;
        }
        // A first column of distinct whole numbers numbers the rows.
        let first = col.index == 0 && min >= 0.0 && distinct * 50 >= nonnull as usize * 49;
        // A name that says amount ("Receita 2025") is never a key, even when
        // its values happen to run in sequence.
        let amount = has(w, &ADDITIVE) || has(w, &NOT_ADDITIVE);
        if ints && info.money.is_none() && (leading || (unique && (has(w, &ID_WORDS) || (sequential || fixed || first) && !amount))) {
            info.role = if leading && !unique { Role::Category } else { Role::Id };
            return info;
        }
        if ints && min >= 1900.0 && max <= 2100.0 && (has(w, &YEAR_WORDS) || nd <= 60) && info.money.is_none() {
            info.role = Role::Year;
            col.merge_numeric();
            info.interest = interest(col, &info.words, rows);
            return info;
        }
        let countable = !info.additive && info.money.is_none() && !info.pct;
        // Codes written as numbers: HTTP status 200/404/500, store 1–12.
        let spread = max - min + 1.0 > nd as f64 * 2.0;
        if ints && countable && nd <= 15 && !names_scale(w, max) && (has(w, &GROUP_WORDS) || min >= 100.0 && spread) {
            info.role = Role::Category;
            col.merge_numeric();
            info.interest = interest(col, &info.words, rows);
            return info;
        }
        if ints && countable && nd <= 15 && max - min <= 1000.0 {
            info.role = Role::Discrete;
            info.rating = min >= 0.0 && max <= 10.0 && nd >= 3 && (has_prefix(w, &RATING_WORDS) || names_scale(w, max));
            col.merge_numeric();
            info.interest = interest(col, &info.words, rows);
            return info;
        }
        info.role = Role::Measure;
        return info;
    }

    // Codes: e-mails, CPFs, phones…
    if has(w, &CEP_WORDS) && share(col.patterns[Pattern::Cep.index()] + col.num_ok) >= 0.8 {
        info.role = Role::Code(Pattern::Cep);
        return info;
    }
    let best = PATTERNS.iter().max_by_key(|p| col.patterns[p.index()]).copied();
    if let Some(p) = best
        && share(col.patterns[p.index()]) >= 0.6
    {
        info.role = if p == Pattern::Uuid { Role::Id } else { Role::Code(p) };
        return info;
    }

    let avg_len = col.len_sum as f64 / nonnull as f64;
    let unique = distinct as f64 >= nonnull as f64 * 0.9;
    if unique && avg_len <= 40.0 {
        let codey = col.dict.iter().take(200).filter(|e| !e.key.contains(' ') && e.key.bytes().any(|b| b.is_ascii_digit())).count();
        if codey * 10 >= col.dict.len().min(200) * 8 {
            info.role = Role::Id;
            return info;
        }
    }
    if let Some(c) = choices(col) {
        info.role = Role::Choices;
        info.choices = Some(c);
        return info;
    }
    let mut counts: Vec<u32> = col.dict.iter().map(|e| e.count).collect();
    counts.sort_unstable_by(|a, b| b.cmp(a));
    let top10: u32 = counts.iter().take(10).sum();
    let repeats = distinct * 2 <= nonnull as usize;
    // Names that come back row after row (a student per subject) group too.
    let often = distinct * 5 <= nonnull as usize && distinct <= 2000;
    if repeats && (distinct <= 60 || often || (distinct <= 300 && top10 as f64 >= nonnull as f64 * 0.6)) && avg_len <= 60.0 {
        info.role = Role::Category;
        info.interest = interest(col, &info.words, rows);
        return info;
    }
    info.role = Role::Text;
    info
}

/// A column that is always "BRL" or "USD" ("Currency", "Moeda") tells the
/// currency of the amounts next to it.
pub fn currency_from_table(cols: &[Col], infos: &mut [Info]) {
    let money = cols.iter().zip(infos.iter()).find_map(|(c, i)| {
        let named = has(&i.words, &["currency", "moeda", "currency_code"]);
        (named && i.role == Role::Constant).then(|| match c.dict.first().map(|e| e.key.as_str()) {
            Some("brl" | "r$" | "real" | "reais") => Some("R$"),
            Some("usd" | "us$" | "dolar") => Some("US$"),
            Some("eur" | "euro") => Some("€"),
            Some("gbp") => Some("£"),
            _ => None,
        })?
    });
    let Some(m) = money else { return };
    for i in infos.iter_mut() {
        if i.role == Role::Measure && i.money.is_none() && !i.pct && i.duration.is_none() && has(&i.words, &ADDITIVE) {
            i.money = Some(m);
        }
    }
}

/// A question that states its scale: "De 1 a 5, quanto…", "nota (0-10)".
fn names_scale(w: &[String], max: f64) -> bool {
    w.windows(3).any(|x| {
        let (a, b) = (x[0].parse::<u32>(), x[2].parse::<u32>());
        matches!(x[1].as_str(), "a" | "ate" | "to") && matches!((a, b), (Ok(0 | 1), Ok(b)) if (4..=10).contains(&b) && max <= b as f64)
    }) || w.windows(2).any(|x| matches!((x[0].parse::<u32>(), x[1].parse::<u32>()), (Ok(0 | 1), Ok(b)) if (4..=10).contains(&b) && max <= b as f64))
}

/// Answers to a "pick all that apply" question: cells listing options
/// from a short list ("Instagram, WhatsApp", "YouTube; TikTok"), many with
/// two or more. The separator and each option with the rows that picked it.
pub fn choices(col: &Col) -> Option<(&'static str, Vec<(String, u32)>)> {
    if col.dict.len() < 6 || col.overflowed() {
        return None;
    }
    let rows = col.nonnull() as f64;
    let mut key = String::new();
    for sep in [", ", ";", " | ", " / "] {
        let mut items: std::collections::HashMap<&str, u32> = std::collections::HashMap::new();
        let mut multi = 0u32;
        for e in &col.dict {
            let mut n = 0;
            for p in e.key.split(sep).map(str::trim).filter(|p| !p.is_empty()) {
                *items.entry(p).or_default() += e.count;
                n += 1;
            }
            if n >= 2 {
                multi += e.count;
            }
        }
        // Few options, combined in many ways; words, not numbers.
        if (multi as f64) < rows * 0.25 || items.len() > 40 || items.len() >= col.dict.len() {
            continue;
        }
        if items.keys().any(|k| k.len() > 40) || items.keys().filter(|k| k.parse::<f64>().is_ok()).count() * 2 > items.len() {
            continue;
        }
        let mentions: u32 = items.values().sum();
        let rare: u32 = items.values().filter(|&&n| (n as f64) < rows * 0.01).sum();
        if rare as f64 > mentions as f64 * 0.05 {
            continue;
        }
        // Labels as written, from the spellings kept.
        let mut shown: std::collections::HashMap<String, String> = std::collections::HashMap::new();
        for e in &col.dict {
            for v in &e.variants {
                for p in v.0.split(sep.trim()).map(str::trim).filter(|p| !p.is_empty()) {
                    parse::fold_key(p, &mut key);
                    shown.entry(key.clone()).or_insert_with(|| p.to_string());
                }
            }
        }
        let mut out: Vec<(String, u32)> = items.into_iter().map(|(k, n)| (shown.get(k).cloned().unwrap_or_else(|| k.to_string()), n)).collect();
        out.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        return Some((sep, out));
    }
    None
}

/// Reads a column of lengths of time ("00:04:31", "4:31", "271", "1h05")
/// into seconds, as a measure. "m:ss" or "h:mm" is told by the rest: when
/// the full "h:mm:ss" values never reach an hour, two parts are minutes.
fn to_duration(col: &mut Col, info: &mut Info) {
    let parts: Vec<Vec<f64>> = col
        .dict
        .iter()
        .map(|e| e.key.split(':').map(|p| p.trim().replace(',', ".").parse::<f64>().unwrap_or(f64::NAN)).collect())
        .collect();
    let full: Vec<&Vec<f64>> = parts.iter().filter(|p| p.len() == 3).collect();
    let short_is_minutes = if full.is_empty() {
        parts.iter().filter(|p| p.len() == 2).any(|p| p[0] >= 24.0)
    } else {
        full.iter().filter(|p| p[0] == 0.0).count() * 10 >= full.len() * 9
    };
    let (mut shapes, mut kinds) = ([0u32; 3], 0usize);
    let secs: Vec<f64> = col
        .dict
        .iter()
        .zip(&parts)
        .map(|(e, p)| match p.as_slice() {
            [h, m, s] => {
                shapes[0] += e.count;
                h * 3600.0 + m * 60.0 + s
            }
            [a, b] => {
                shapes[1] += e.count;
                if short_is_minutes { a * 60.0 + b } else { a * 3600.0 + b * 60.0 }
            }
            [x] if x.is_finite() => {
                shapes[2] += e.count;
                *x
            }
            _ => f64::NAN,
        })
        .collect();
    kinds += shapes.iter().filter(|&&n| n > 0).count();
    col.num = col.cat.iter().map(|&id| secs.get(id as usize).copied().unwrap_or(f64::NAN)).collect();
    col.num_ok = col.num.iter().filter(|x| x.is_finite()).count() as u32;
    info.role = Role::Measure;
    info.duration = Some(1.0);
    info.time_only = false;
    info.has_time = false;
    if kinds > 1 {
        let names = ["h:mm:ss", if short_is_minutes { "m:ss" } else { "h:mm" }, "segundos"];
        let used: Vec<String> = (0..3).filter(|&i| shapes[i] > 0).map(|i| format!("{} ({})", names[i], fmt::count(shapes[i] as usize))).collect();
        info.remark = Some(format!("durações escritas de {} jeitos: {}; todas lidas como tempo.", kinds, used.join(", ")));
    }
}

fn util_excel_epoch() -> f64 {
    crate::util::civil_days(1899, 12, 30).unwrap_or(0) as f64
}

fn parse_serial(min: f64, max: f64, lo: f64, hi: f64) -> bool {
    min >= lo && max <= hi
}

/// How good a column is for grouping: a handful of values that cover most
/// rows, none hogging them all, and a name like "cidade" or "tipo".
fn interest(col: &Col, words: &[String], rows: usize) -> f32 {
    let d = col.distinct();
    let base = match d {
        0 | 1 => 0.0,
        2..=12 => 1.0,
        13..=30 => 0.75,
        31..=60 => 0.45,
        _ => 0.15,
    };
    let coverage = col.nonnull() as f32 / rows.max(1) as f32;
    let top = col.dict.iter().map(|e| e.count).max().unwrap_or(0) as f32 / col.nonnull().max(1) as f32;
    let hog = if top > 0.95 {
        0.2
    } else if top > 0.85 {
        0.6
    } else {
        1.0
    };
    let boost = if has(words, &GROUP_WORDS) { 0.6 } else { 0.0 };
    base * coverage * hog + boost
}

/// Scores a measure for being the one the file is about.
pub fn main_score(col: &Col, info: &Info) -> f32 {
    const MAIN: [&str; 23] = [
        "valor", "total", "receita", "faturamento", "venda", "vendas", "realizado", "amount", "revenue", "sales", "preco", "price",
        "salario", "salary", "custo", "cost", "pib", "renda", "income", "montante", "receitas", "gasto", "saldo",
    ];
    let mut s = 0.0;
    if let Some(i) = info.words.iter().filter_map(|w| MAIN.iter().position(|m| m == w)).min() {
        s += 10.0 - i as f32 * 0.3;
    }
    if info.money.is_some() {
        s += 3.0;
    }
    if has(&info.words, &["unit", "unitario", "unitaria", "medio", "media", "avg", "saldo"]) {
        s -= 4.0;
    }
    // "Valor total" over "Valor dos produtos".
    if has(&info.words, &["total"]) {
        s += 1.0;
    }
    if info.pct {
        s -= 2.0;
    }
    s + 2.0 * col.num_ok as f32 / col.cat.len().max(1) as f32 - col.index as f32 * 0.01
}
