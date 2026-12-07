//! Numbers, dates and column names as the insights show them, pt-BR style.

use crate::util;

/// Year, month and day of a [`util::date_serial`] day count.
pub fn ymd(serial: f64) -> (i64, u32, u32) {
    let z = serial.floor() as i64;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let y = yoe + era * 400 + i64::from(m <= 2);
    (y, m, d)
}

/// Day count of 1970-01-01, to go from Unix time to serials.
pub fn unix_epoch() -> f64 {
    util::civil_days(1970, 1, 1).unwrap_or(0) as f64
}

/// Today, as a day count.
pub fn today() -> f64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    unix_epoch() + (secs / 86_400) as f64
}

/// 0 = domingo.
pub fn weekday(serial: f64) -> usize {
    ((serial.floor() - unix_epoch()) as i64 + 4).rem_euclid(7) as usize
}

pub const MONTHS: [&str; 12] = ["jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez"];
pub const WEEKDAYS: [&str; 7] = ["domingo", "segunda", "terça", "quarta", "quinta", "sexta", "sábado"];

pub fn date(serial: f64) -> String {
    let (y, m, d) = ymd(serial);
    format!("{d:02}/{m:02}/{y}")
}

pub fn month(y: i64, m: u32) -> String {
    format!("{}/{:02}", MONTHS[(m as usize).clamp(1, 12) - 1], y.rem_euclid(100))
}

fn trim_decimals(s: String) -> String {
    if s.contains(',') {
        s.trim_end_matches('0').trim_end_matches(',').to_string()
    } else {
        s
    }
}

/// `x` with `dec` decimals, pt-BR separators, no trailing zeros.
pub fn plain(x: f64, dec: usize) -> String {
    let s = format!("{:.dec$}", x.abs());
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let mut out = String::new();
    if x < 0.0 && s.bytes().any(|b| b.is_ascii_digit() && b != b'0') {
        out.push('-');
    }
    out.push_str(&util::fmt_int(int.parse().unwrap_or(0)));
    if !frac.is_empty() {
        out.push(',');
        out.push_str(frac);
    }
    trim_decimals(out)
}

/// Short form for a headline: 665 mil, 1,9 mi, 8.940, 19,99, 0,66.
pub fn compact(x: f64) -> String {
    let a = x.abs();
    let sign = if x < 0.0 { "-" } else { "" };
    let scaled = |v: f64, unit: &str| {
        let dec = if v >= 100.0 { 0 } else { 1 };
        format!("{sign}{} {unit}", plain(v, dec))
    };
    if a >= 1e9 {
        scaled(a / 1e9, "bi")
    } else if a >= 1e6 {
        scaled(a / 1e6, "mi")
    } else if a >= 1e5 {
        scaled(a / 1e3, "mil")
    } else if a >= 100.0 {
        format!("{sign}{}", plain(a, 0))
    } else if a >= 1.0 {
        format!("{sign}{}", plain(a, 2))
    } else if a == 0.0 {
        "0".into()
    } else {
        let dec = (2 - a.log10().floor() as i32).clamp(2, 6) as usize;
        format!("{sign}{}", plain(a, dec))
    }
}

/// A value of a column: money gets its symbol, percents their sign.
pub fn value(x: f64, money: Option<&str>, pct: bool) -> String {
    match (money, pct) {
        // Cents stay whole: R$ 19,90, not R$ 19,9.
        (Some(m), _) if x.abs() < 100.0 && x.fract() != 0.0 => format!("{m} {}", money_cents(x)),
        (Some(m), _) => format!("{m} {}", compact(x)),
        (None, true) => format!("{}%", plain(x, if x.abs() < 10.0 { 1 } else { 0 })),
        _ => compact(x),
    }
}

fn money_cents(x: f64) -> String {
    let s = format!("{:.2}", x.abs());
    let (int, frac) = s.split_once('.').unwrap_or((&s, "00"));
    format!("{}{int},{frac}", if x < 0.0 { "-" } else { "" })
}

/// Share of a whole: 38%, 5,8%, 0,4%, <0,1%.
pub fn share(part: f64, whole: f64) -> String {
    if whole <= 0.0 {
        return "–".into();
    }
    let p = part / whole * 100.0;
    if p >= 10.0 || p == 0.0 {
        format!("{p:.0}%")
    } else if p >= 0.1 {
        format!("{}%", plain(p, 1))
    } else {
        "<0,1%".into()
    }
}

pub fn count(n: usize) -> String {
    util::fmt_int(n)
}

/// Hours as the most natural unit: 45 min, 6,2 h, 3,5 dias, 4,1 anos.
pub fn duration_days(days: f64) -> String {
    let a = days.abs();
    let sign = if days < 0.0 { "-" } else { "" };
    let secs = (a * 86_400.0).round();
    if secs < 60.0 {
        format!("{sign}{secs} s")
    } else if secs < 600.0 {
        let s = secs as u32;
        format!("{sign}{} min {:02} s", s / 60, s % 60)
    } else if a < 1.0 / 24.0 {
        format!("{sign}{} min", plain(a * 1440.0, 0))
    } else if a < 2.0 {
        format!("{sign}{} h", plain(a * 24.0, 1))
    } else if a < 60.0 {
        format!("{sign}{} dias", plain(a, 1))
    } else if a < 730.0 {
        format!("{sign}{} meses", plain(a / 30.44, 1))
    } else {
        format!("{sign}{} anos", plain(a / 365.25, 1))
    }
}

/// Column names people can read: `data_anuncio` → "Data anúncio".
pub fn humanize(name: &str) -> String {
    let spaced: String = name.replace(['_', '.'], " ");
    let mut words: Vec<String> = spaced
        .split_whitespace()
        .map(|w| {
            let lower = w.to_lowercase();
            let fixed = match lower.as_str() {
                "preco" => "preço",
                "area" => "área",
                "numero" => "número",
                "codigo" => "código",
                "salario" => "salário",
                "media" => "média",
                "medio" => "médio",
                "regiao" => "região",
                "municipio" => "município",
                "populacao" => "população",
                "descricao" => "descrição",
                "observacao" => "observação",
                "observacoes" => "observações",
                "situacao" => "situação",
                "anuncio" => "anúncio",
                "duracao" => "duração",
                "ligacao" => "ligação",
                "inicio" => "início",
                "termino" => "término",
                "versao" => "versão",
                "usuario" => "usuário",
                "servico" => "serviço",
                "servicos" => "serviços",
                "solicitacao" => "solicitação",
                "funcao" => "função",
                "veiculo" => "veículo",
                "matricula" => "matrícula",
                "periodo" => "período",
                "titulo" => "título",
                "minimo" => "mínimo",
                "maximo" => "máximo",
                "indice" => "índice",
                "proximo" => "próximo",
                "horario" => "horário",
                "conclusao" => "conclusão",
                "previsao" => "previsão",
                "orcado" => "orçado",
                "genero" => "gênero",
                "familia" => "família",
                "razao" => "razão",
                "inscricao" => "inscrição",
                "educacao" => "educação",
                "saude" => "saúde",
                "agencia" => "agência",
                "logistica" => "logística",
                "satisfacao" => "satisfação",
                "avaliacao" => "avaliação",
                "nao" => "não",
                "unitario" => "unitário",
                "endereco" => "endereço",
                "condominio" => "condomínio",
                "admissao" => "admissão",
                "ultima" => "última",
                "ultimo" => "último",
                "historico" => "histórico",
                "resolucao" => "resolução",
                "referencia" => "referência",
                "mes" => "mês",
                "operacao" => "operação",
                "transacao" => "transação",
                "emissao" => "emissão",
                "comissao" => "comissão",
                "pais" => "país",
                "orcamento" => "orçamento",
                "credito" => "crédito",
                "debito" => "débito",
                "pib" => "PIB",
                "idh" => "IDH",
                "uf" => "UF",
                "cpf" => "CPF",
                "cnpj" => "CNPJ",
                "cep" => "CEP",
                "id" => "ID",
                "nps" => "NPS",
                "sla" => "SLA",
                "m2" => "m²",
                "km2" => "km²",
                "qtd" => "qtd.",
                "pct" => "%",
                _ => "",
            };
            if fixed.is_empty() { w.to_string() } else { fixed.to_string() }
        })
        .collect();
    // A unit at the end: "temperatura_c" → "Temperatura (°C)".
    if words.len() > 1 {
        let unit = match words[words.len() - 1].to_lowercase().as_str() {
            "c" => Some("°C"),
            "f" => Some("°F"),
            "h" | "hrs" | "horas" => Some("h"),
            "ms" => Some("ms"),
            "s" | "seg" => Some("s"),
            "min" => Some("min"),
            "kg" => Some("kg"),
            "km" => Some("km"),
            "kwh" => Some("kWh"),
            "mm" => Some("mm"),
            "cm" => Some("cm"),
            _ => None,
        };
        if let Some(u) = unit {
            let n = words.len() - 1;
            words[n] = format!("({u})");
        }
    }
    let mut out = words.join(" ");
    if let Some(first) = out.chars().next()
        && first.is_lowercase()
    {
        let up: String = first.to_uppercase().collect();
        out.replace_range(..first.len_utf8(), &up);
    }
    out
}

/// A row of the table as people count it (1-based).
pub fn line(r: usize) -> String {
    util::fmt_int(r + 1)
}

/// A tiny chart for the terminal report.
pub fn spark(values: &[f64]) -> String {
    const BARS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let finite = values.iter().copied().filter(|v| v.is_finite());
    let (min, max) = finite.fold((f64::MAX, f64::MIN), |(a, b), v| (a.min(v), b.max(v)));
    if min < 0.0 {
        // Signed: lowest to highest, so a run of losses still shows a shape.
        let span = (max - min).max(f64::MIN_POSITIVE);
        return values
            .iter()
            .map(|v| if v.is_finite() { BARS[(((v - min) / span) * 7.0).round().clamp(0.0, 7.0) as usize] } else { ' ' })
            .collect();
    }
    values
        .iter()
        .map(|v| if max <= 0.0 || !(*v > 0.0) { ' ' } else { BARS[((v / max) * 7.0).round().clamp(0.0, 7.0) as usize] })
        .collect()
}

/// "1 valor", "3 valores".
pub fn plural(n: usize, one: &str, many: &str) -> String {
    format!("{} {}", count(n), if n == 1 { one } else { many })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_round_trip() {
        for (y, m, d) in [(1970, 1, 1), (2026, 2, 28), (2024, 2, 29), (1899, 12, 30), (2026, 12, 5)] {
            let s = util::civil_days(y, m, d).unwrap() as f64;
            assert_eq!(ymd(s), (y, m, d));
        }
        assert_eq!(weekday(util::civil_days(2026, 12, 5).unwrap() as f64), 6);
    }

    #[test]
    fn formats_compactly() {
        assert_eq!(compact(665_000.0), "665 mil");
        assert_eq!(compact(1_920_000.0), "1,9 mi");
        assert_eq!(compact(8940.0), "8.940");
        assert_eq!(compact(19.99), "19,99");
        assert_eq!(compact(0.6612), "0,661");
        assert_eq!(compact(12_400_000_000.0), "12,4 bi");
        assert_eq!(value(665_000.0, Some("R$"), false), "R$ 665 mil");
        assert_eq!(value(19.9, Some("R$"), false), "R$ 19,90");
        assert_eq!(value(-0.5, Some("R$"), false), "R$ -0,50");
        assert_eq!(value(12.0, Some("R$"), false), "R$ 12");
        assert_eq!(share(38.2, 100.0), "38%");
        assert_eq!(share(5.84, 100.0), "5,8%");
        assert_eq!(humanize("data_anuncio"), "Data anúncio");
        assert_eq!(humanize("preco"), "Preço");
        assert_eq!(humanize("area_m2"), "Área m²");
    }
}
