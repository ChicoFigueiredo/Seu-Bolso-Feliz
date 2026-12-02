//! O mascaramento do nível Parcial (spec 18, D10): antes de QUALQUER envio ao provedor, o
//! texto livre perde CPF, CNPJ, número de conta e agência, chave Pix e ID do Pix. Ficam o
//! nome, o valor, a data, a ocorrência e o centro.
//!
//! A regra é a de `sbf-mascara`, a mesma do Hub; aqui só se escolhe o estilo rotulado.
//!
//! As trocas são idempotentes: um texto já mascarado passa de novo sem mudar. A forma é a dos
//! formatos conhecidos; o que não casa com nenhum fica como está (por isso o corte final no
//! envio também mascara tudo o que sai, e as ferramentas locais é que casam por esses números).

use sbf_mascara::Estilo;

/// O que o provedor lê no lugar de cada dado (as marcas vêm de `sbf-mascara`).
pub const CPF: &str = "[CPF]";
pub const CNPJ_MASCARADO: &str = "[CNPJ]";
pub const CHAVE_PIX: &str = "[CHAVE-PIX]";
pub const ID_PIX: &str = "[ID-PIX]";
pub const CONTA_MASCARADA: &str = "[CONTA]";
pub const AGENCIA_MASCARADA: &str = "[AGENCIA]";
pub const NUMERO: &str = "[NUMERO]";

/// Mascara o texto livre (a ordem, o texto de um documento, a saída de uma ferramenta).
#[must_use]
pub fn mascarar(texto: &str) -> String {
    sbf_mascara::mascarar(texto, Estilo::Rotulado)
}

/// Mascara todo texto de um JSON (chaves ficam; só os valores de texto passam pela troca).
#[must_use]
pub fn mascarar_json(v: &serde_json::Value) -> serde_json::Value {
    use serde_json::Value;
    match v {
        Value::String(s) => Value::String(mascarar(s)),
        Value::Array(a) => Value::Array(a.iter().map(mascarar_json).collect()),
        Value::Object(m) => Value::Object(
            m.iter()
                .map(|(k, v)| (k.clone(), mascarar_json(v)))
                .collect(),
        ),
        outro => outro.clone(),
    }
}

#[cfg(test)]
mod testes {
    use super::*;
    use sbf_mascara::Detector;

    #[test]
    fn as_marcas_publicas_sao_as_do_crate() {
        let m = |d| Estilo::Rotulado.marca(d);
        assert_eq!(CPF, m(Detector::Cpf));
        assert_eq!(CNPJ_MASCARADO, m(Detector::Cnpj));
        assert_eq!(CHAVE_PIX, m(Detector::Email));
        assert_eq!(ID_PIX, m(Detector::IdDoPix));
        assert_eq!(CONTA_MASCARADA, m(Detector::Conta));
        assert_eq!(AGENCIA_MASCARADA, m(Detector::Agencia));
        assert_eq!(NUMERO, m(Detector::NumeroLongo));
    }

    #[test]
    fn cpf_formatado_e_sem_formato() {
        assert_eq!(
            mascarar("Pix para 123.456.789-09 hoje"),
            "Pix para [CPF] hoje"
        );
        assert_eq!(mascarar("cpf 12345678909."), "cpf [CPF].");
    }

    #[test]
    fn cnpj_antes_do_cpf() {
        assert_eq!(mascarar("12.345.678/0001-95"), "[CNPJ]");
        assert_eq!(mascarar("12345678000195"), "[CNPJ]");
    }

    #[test]
    fn id_do_pix_e_chave_aleatoria() {
        let id = format!("E{}", "a1B2c3D4".repeat(4));
        assert_eq!(mascarar(&format!("id {id} ok")), "id [ID-PIX] ok");
        assert_eq!(
            mascarar("chave 123e4567-e89b-12d3-a456-426614174000"),
            "chave [CHAVE-PIX]"
        );
    }

    #[test]
    fn email_e_telefone_sao_chaves() {
        assert_eq!(mascarar("fulana@exemplo.com.br"), "[CHAVE-PIX]");
        assert_eq!(mascarar("ligue (31) 99999-1234"), "ligue [CHAVE-PIX]");
        assert_eq!(mascarar("+55 31 98888-7777"), "[CHAVE-PIX]");
    }

    #[test]
    fn agencia_e_conta() {
        assert_eq!(
            mascarar("agência 1234 conta 56789-0"),
            "agência [AGENCIA] conta [CONTA]"
        );
        assert_eq!(
            mascarar("Ag.: 0001 C/C 123456-7"),
            "Ag. [AGENCIA] C/C [CONTA]"
        );
        assert_eq!(mascarar("1234/56789-0"), "[CONTA]");
    }

    #[test]
    fn nome_valor_data_centro_ficam() {
        let t = "Paguei a DigitalOcean R$ 1.500,00 em 2026-12-01 no centro LG, conta de luz 150,00";
        assert_eq!(mascarar(t), t);
        assert_eq!(mascarar("conta 1.500,00"), "conta 1.500,00");
    }

    #[test]
    fn numero_longo_sem_pontuacao_ou_com_qualquer_pontuacao() {
        assert_eq!(mascarar("Fulano (PIX 12345678901)"), "Fulano (PIX [CPF])");
        assert_eq!(mascarar("Beltrano 987654321"), "Beltrano [NUMERO]");
        assert_eq!(mascarar("tel 31 98888 7777 ok"), "tel [NUMERO] ok");
        assert_eq!(mascarar("ref 1234.5678/90"), "ref [NUMERO]");
        assert_eq!(mascarar("pix 1234567890123456"), "pix [NUMERO]");
    }

    #[test]
    fn valores_datas_ids_e_numeros_curtos_ficam() {
        for t in [
            "R$ 1.234,56",
            "R$ 12.345.678,90",
            "R$ 123.456.789,00",
            "vence 2026-12-05 e 05/12/2026",
            "2026-12-01 15000 centavos",
            "rec_0123456789abcdef:2026-12",
            "12345678",
            "falta 15000 de 20000",
        ] {
            assert_eq!(mascarar(t), t, "{t}");
        }
    }

    #[test]
    fn e_idempotente() {
        let t = mascarar("cpf 123.456.789-09 e conta 56789-0, fulana@exemplo.com, pix 12345678901");
        assert_eq!(mascarar(&t), t);
    }

    #[test]
    fn json_mascara_so_os_textos() {
        let v = serde_json::json!({"nome": "Josi 123.456.789-09", "valor": 12345678909_i64});
        let m = mascarar_json(&v);
        assert_eq!(m["nome"], "Josi [CPF]");
        assert_eq!(m["valor"], 12345678909_i64);
    }
}
