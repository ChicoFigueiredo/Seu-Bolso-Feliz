//! Máscara de texto livre (spec 18, D10). Todo texto que o usuário escreveu e que vem do plano
//! (nome da ocorrência, centro, origem do pagamento, tipo de prova, mensagem de ação) passa por
//! [`mascarar_texto`] antes de entrar numa Tela ou resposta. Ids internos (`screenId`, id de
//! componente, `params`) são hashes ou ids do plano, não texto livre, e não passam por aqui.

use sbf_mascara::{Estilo, PONTOS};

/// O que substitui o dado sensível.
pub const MASCARA: &str = PONTOS;

/// Troca por [`MASCARA`] e-mails, chaves aleatórias, IDs do Pix, CPF, CNPJ, telefones, contas
/// e sequências de 9 ou mais dígitos. Valores em reais, datas e números curtos ficam. A regra
/// é a de `sbf-mascara` (uma só para o Hub e para a Rita).
#[must_use]
pub fn mascarar_texto(texto: &str) -> String {
    sbf_mascara::mascarar(texto, Estilo::Pontos)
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
