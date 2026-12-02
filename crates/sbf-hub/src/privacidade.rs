//! Máscara de texto livre (spec 18, D10). Todo texto que o usuário escreveu e que vem do plano
//! (nome da ocorrência, centro, origem do pagamento, tipo de prova, mensagem de ação) passa por
//! [`mascarar_texto`] antes de entrar numa Tela ou resposta. Ids internos (`screenId`, id de
//! componente, `params`) são hashes ou ids do plano, não texto livre, e não passam por aqui.

use std::sync::LazyLock;

use regex::{Captures, Regex};

/// O que substitui o dado sensível.
pub const MASCARA: &str = "•••";

/// Dígitos a partir dos quais uma sequência é CPF, CNPJ, telefone, conta ou chave.
const MINIMO_DE_DIGITOS: usize = 9;

static EMAIL: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)*\.[A-Za-z]{2,}")
        .expect("email")
});
static UUID: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}\b")
        .expect("uuid")
});
static ID_DO_PIX: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\b[ED][A-Za-z0-9]{31,32}\b").expect("id do pix"));
/// Dígitos separados por ponto, traço, barra ou espaço; com "(" na frente e ")" no meio.
static DIGITOS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\(?\d(?:(?:[.\-/ ]|\) | \()?\d)*").expect("digitos"));

fn depois_de_reais(texto: &str, inicio: usize) -> bool {
    let antes = texto[..inicio].trim_end_matches([' ', '\u{a0}']);
    antes.ends_with("R$")
}

/// Troca por [`MASCARA`] e-mails, chaves aleatórias e IDs do Pix, e sequências de 9 ou mais
/// dígitos (com ou sem `.`, `-`, `/`, espaço ou parênteses no meio). Valores em reais, datas e
/// números curtos ficam como estão.
#[must_use]
pub fn mascarar_texto(texto: &str) -> String {
    let t = EMAIL.replace_all(texto, MASCARA);
    let t = UUID.replace_all(&t, MASCARA);
    let t = ID_DO_PIX.replace_all(&t, MASCARA);
    let origem = t.to_string();
    DIGITOS
        .replace_all(&origem, |c: &Captures| {
            let m = c.get(0).expect("casamento");
            let digitos = m.as_str().chars().filter(char::is_ascii_digit).count();
            if digitos >= MINIMO_DE_DIGITOS && !depois_de_reais(&origem, m.start()) {
                MASCARA.to_owned()
            } else {
                m.as_str().to_owned()
            }
        })
        .into_owned()
}

#[cfg(test)]
mod testes {
    use super::*;

    #[test]
    fn mascara_cada_formato() {
        let casos = [
            ("Fulano (PIX 12345678901)", "Fulano (PIX •••)"),
            ("Beltrano PIX 12345678901)", "Beltrano PIX •••)"),
            ("CPF 123.456.789-01 ok", "CPF ••• ok"),
            ("CNPJ 12.345.678/0001-90.", "CNPJ •••."),
            ("tel (31) 98765-4321 fim", "tel ••• fim"),
            ("tel 31 98765 4321 fim", "tel ••• fim"),
            ("tel 31987654321", "tel •••"),
            ("a fulano@exemplo.com.br b", "a ••• b"),
            (
                "chave 123e4567-e89b-12d3-a456-426614174000 x",
                "chave ••• x",
            ),
            ("id E12345678202612011230abcdEFGH123 x", "id ••• x"),
            ("id D12345678202612011230abcdEFGH123", "id •••"),
            // Com 32 ou 33 caracteres (alguns bancos imprimem um a mais), como no comprovante.
            ("id E18236120202612011234abcdef0123x x", "id ••• x"),
            ("id E18236120202612011234abcdef0123xZ x", "id ••• x"),
        ];
        for (entrada, saida) in casos {
            assert_eq!(mascarar_texto(entrada), saida, "{entrada}");
        }
    }

    #[test]
    fn deixa_reais_datas_e_numeros_curtos() {
        for t in [
            "R$ 1.234,56",
            "R$ 123.456.789,00",
            "vence 05/12",
            "05/12/2026",
            "2026-12-05",
            "parcela 3/12",
            "12345678",
            "Diarista",
            "Aluguel · 150",
        ] {
            assert_eq!(mascarar_texto(t), t);
        }
    }
}
