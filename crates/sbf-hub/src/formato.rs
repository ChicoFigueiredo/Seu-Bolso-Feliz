//! Texto e tempo da ponte: "R$ 1.234,56", datas de São Paulo e o instante em ISO.
//!
//! O dia nunca sai de `toISOString().slice(0,10)` nem do relógio em UTC: vem de
//! [`Data::de_instante_em_sao_paulo`].

use sbf_livro::Data;
use sbf_livro::data::DESLOCAMENTO_SAO_PAULO;

/// `150_00` vira `R$ 150,00`; `123_456` vira `R$ 1.234,56`; negativo leva o sinal na frente.
#[must_use]
pub fn brl(centavos: i64) -> String {
    let sinal = if centavos < 0 { "-" } else { "" };
    let a = centavos.unsigned_abs();
    let (inteiro, cents) = (a / 100, a % 100);
    let digitos = inteiro.to_string();
    let mut com_pontos = String::new();
    for (i, c) in digitos.chars().enumerate() {
        if i > 0 && (digitos.len() - i) % 3 == 0 {
            com_pontos.push('.');
        }
        com_pontos.push(c);
    }
    format!("{sinal}R$ {com_pontos},{cents:02}")
}

/// `05/12`.
#[must_use]
pub fn dia_mes(d: Data) -> String {
    format!("{:02}/{:02}", d.dia, d.mes)
}

/// `05/12/2026`.
#[must_use]
pub fn dia_mes_ano(d: Data) -> String {
    format!("{:02}/{:02}/{:04}", d.dia, d.mes, d.ano)
}

/// O dia de São Paulo de um instante em milissegundos Unix.
#[must_use]
pub fn dia_de(ms: i64) -> Data {
    Data::de_instante_em_sao_paulo(ms.div_euclid(1000))
}

/// A hora de São Paulo de um instante (0 a 23).
#[must_use]
pub fn hora_de(ms: i64) -> u32 {
    let s = ms.div_euclid(1000) + DESLOCAMENTO_SAO_PAULO;
    u32::try_from(s.rem_euclid(86_400) / 3600).unwrap_or(0)
}

/// `HH:MM` em São Paulo.
#[must_use]
pub fn hora_minuto(ms: i64) -> String {
    let s = ms.div_euclid(1000) + DESLOCAMENTO_SAO_PAULO;
    let r = s.rem_euclid(86_400);
    format!("{:02}:{:02}", r / 3600, (r % 3600) / 60)
}

/// `2026-12-01T14:03:09.123Z` (UTC, como o `generatedAt` do contrato).
#[must_use]
pub fn iso_utc(ms: i64) -> String {
    let dias = ms.div_euclid(86_400_000);
    let resto = ms.rem_euclid(86_400_000);
    let d = Data::de_dias_desde_1970(dias);
    format!(
        "{d}T{:02}:{:02}:{:02}.{:03}Z",
        resto / 3_600_000,
        (resto % 3_600_000) / 60_000,
        (resto % 60_000) / 1000,
        resto % 1000
    )
}

/// O instante, em segundos Unix, de um texto ISO 8601 com deslocamento: `2026-11-28T14:03:00-03:00`,
/// `2026-11-28T17:03:00Z`, com ou sem fração de segundo. Sem deslocamento, ou fora do formato,
/// `None`: não se adivinha o fuso de uma data que o aparelho não carimbou.
#[must_use]
pub fn instante_de_iso(texto: &str) -> Option<i64> {
    let (dia, resto) = texto.trim().split_once(['T', 't'])?;
    let data = Data::de_iso(dia)?;
    let hora = resto.get(..8)?;
    let (h, m, s) = (
        hora.get(0..2)?.parse::<i64>().ok()?,
        hora.get(3..5)?.parse::<i64>().ok()?,
        hora.get(6..8)?.parse::<i64>().ok()?,
    );
    if hora.as_bytes().get(2) != Some(&b':')
        || hora.as_bytes().get(5) != Some(&b':')
        || !(0..24).contains(&h)
        || !(0..60).contains(&m)
        || !(0..61).contains(&s)
    {
        return None;
    }
    let mut cauda = &resto[8..];
    if let Some(fracao) = cauda.strip_prefix('.') {
        let digitos = fracao.bytes().take_while(u8::is_ascii_digit).count();
        if digitos == 0 {
            return None;
        }
        cauda = &fracao[digitos..];
    }
    let deslocamento = match cauda {
        "Z" | "z" => 0,
        c if c.len() == 6 && (c.starts_with('+') || c.starts_with('-')) => {
            let hh = c.get(1..3)?.parse::<i64>().ok()?;
            let mm = c.get(4..6)?.parse::<i64>().ok()?;
            if c.as_bytes().get(3) != Some(&b':') || hh > 23 || mm > 59 {
                return None;
            }
            let total = hh * 3600 + mm * 60;
            if c.starts_with('-') { -total } else { total }
        }
        _ => return None,
    };
    Some(data.dias_desde_1970() * 86_400 + h * 3600 + m * 60 + s - deslocamento)
}

/// Corta em `max` caracteres, com reticências quando cortou.
#[must_use]
pub fn cortar(texto: &str, max: usize) -> String {
    if texto.chars().count() <= max {
        return texto.to_owned();
    }
    let mut s: String = texto.chars().take(max.saturating_sub(1)).collect();
    s.push('…');
    s
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn reais_com_ponto_de_milhar_e_virgula() {
        assert_eq!(brl(0), "R$ 0,00");
        assert_eq!(brl(5), "R$ 0,05");
        assert_eq!(brl(15_000), "R$ 150,00");
        assert_eq!(brl(123_456), "R$ 1.234,56");
        assert_eq!(brl(100_000_000), "R$ 1.000.000,00");
        assert_eq!(brl(-250), "-R$ 2,50");
    }

    #[test]
    fn o_dia_e_a_hora_sao_os_de_sao_paulo() {
        // 2026-12-20T02:30:00Z = 19/12 23:30 em São Paulo.
        let ms = 1_797_733_800_000;
        assert_eq!(iso_utc(ms), "2026-12-20T02:30:00.000Z");
        assert_eq!(dia_de(ms).to_string(), "2026-12-19");
        assert_eq!(hora_minuto(ms), "23:30");
        assert_eq!(hora_de(ms), 23);
        // Meia-noite em São Paulo é 03:00Z.
        assert_eq!(dia_de(ms + 30 * 60_000).to_string(), "2026-12-20");
        assert_eq!(hora_de(ms + 30 * 60_000), 0);
    }

    #[test]
    fn instante_de_iso_entende_o_deslocamento_e_recusa_o_que_nao_e_carimbado() {
        // 2026-12-20T02:30:00Z.
        let z = 1_797_733_800;
        assert_eq!(instante_de_iso("2026-12-20T02:30:00Z"), Some(z));
        assert_eq!(instante_de_iso("2026-12-19T23:30:00-03:00"), Some(z));
        assert_eq!(instante_de_iso("2026-12-20T05:30:00.123+03:00"), Some(z));
        assert_eq!(instante_de_iso("2026-12-20T02:30:00.5Z"), Some(z));
        // Sem deslocamento, fora do formato ou impossível: nada.
        assert_eq!(instante_de_iso("2026-12-20T02:30:00"), None);
        assert_eq!(instante_de_iso("2026-12-20"), None);
        assert_eq!(instante_de_iso("ontem"), None);
        assert_eq!(instante_de_iso("2026-13-20T02:30:00Z"), None);
        assert_eq!(instante_de_iso("2026-12-20T25:30:00Z"), None);
        assert_eq!(instante_de_iso("2026-12-20T02:30:00+0300"), None);
        assert_eq!(instante_de_iso("2026-12-20T02:30:00.Z"), None);
    }

    #[test]
    fn corta_com_reticencias() {
        assert_eq!(cortar("abc", 5), "abc");
        assert_eq!(cortar("abcdef", 4), "abc…");
    }
}
