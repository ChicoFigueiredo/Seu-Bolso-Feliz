//! Valor e data como a Rita os escreve para o usuário.

use sbf_planejamento::{Centavos, Data};

/// `R$ 1.234,56`.
#[must_use]
pub fn reais(c: Centavos) -> String {
    let sinal = if c.0 < 0 { "-" } else { "" };
    let a = c.0.unsigned_abs();
    let inteiro = (a / 100).to_string();
    let mut milhar = String::new();
    for (i, d) in inteiro.chars().enumerate() {
        if i > 0 && (inteiro.len() - i).is_multiple_of(3) {
            milhar.push('.');
        }
        milhar.push(d);
    }
    format!("{sinal}R$ {milhar},{:02}", a % 100)
}

/// `dd/mm/aaaa`.
#[must_use]
pub fn dia(d: Data) -> String {
    format!("{:02}/{:02}/{:04}", d.dia, d.mes, d.ano)
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn formata_valor_e_data() {
        assert_eq!(reais(Centavos(123_456)), "R$ 1.234,56");
        assert_eq!(reais(Centavos(5)), "R$ 0,05");
        assert_eq!(reais(Centavos(100_000_000)), "R$ 1.000.000,00");
        assert_eq!(dia(Data::nova(2026, 12, 1).unwrap()), "01/12/2026");
    }
}
