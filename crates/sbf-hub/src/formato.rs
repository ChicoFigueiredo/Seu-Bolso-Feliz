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
    fn corta_com_reticencias() {
        assert_eq!(cortar("abc", 5), "abc");
        assert_eq!(cortar("abcdef", 4), "abc…");
    }
}
