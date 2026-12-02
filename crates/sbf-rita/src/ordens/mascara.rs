//! O mascaramento do nível Parcial (spec 18, D10): antes de QUALQUER envio ao provedor, o
//! texto livre perde CPF, CNPJ, número de conta e agência, chave Pix e ID do Pix. Ficam o
//! nome, o valor, a data, a ocorrência e o centro.
//!
//! As trocas são idempotentes: um texto já mascarado passa de novo sem mudar. A forma é a dos
//! formatos conhecidos; o que não casa com nenhum fica como está (por isso o corte final no
//! envio também mascara tudo o que sai, e as ferramentas locais é que casam por esses números).

use std::sync::LazyLock;

use regex::{Captures, Regex};

fn re(padrao: &str) -> Regex {
    Regex::new(padrao).expect("expressão fixa")
}

/// ID do Pix: `E` (ou `D`, devolução) mais 32 caracteres, como `E18236120202612011234abcdef012345`.
static ID_DO_PIX: LazyLock<Regex> = LazyLock::new(|| re(r"\b[ED][0-9A-Za-z]{32}\b"));
static CNPJ: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{2}\.?\d{3}\.?\d{3}/?\d{4}-?\d{2}\b"));
static CPF_FORMATADO: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{3}\.\d{3}\.\d{3}-\d{2}\b"));
static CPF_SEM_FORMATO: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{11}\b"));
static CHAVE_ALEATORIA: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}\b")
});
static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| re(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)+"));
static TELEFONE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:\+55\s?)?\(?\b\d{2}\)?\s?9?\d{4}-\d{4}\b"));
/// Agência e conta depois da palavra que as nomeia ("agência 1234", "conta 12345-6").
static AGENCIA: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\b(ag[eê]ncia|ag\.?)\s*(?:n[ºo°.]\s*)?[:\-]?\s*\d[\d.\-]{2,}\d"));
static CONTA: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(conta(?:\s+corrente|\s+poupan[cç]a)?|c/c|cc)\b\s*(?:n[ºo°.]\s*)?[:\-]?\s*\d[\d.\-]{2,}\d",
    )
});
/// `1234/12345-6`: agência e conta juntas.
static AGENCIA_CONTA: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{3,5}\s?/\s?\d{4,12}-?\d\b"));
/// Número de conta com dígito: `12345-6`.
static CONTA_COM_DIGITO: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{5,12}-\d\b"));

/// O que o provedor lê no lugar de cada dado.
pub const CPF: &str = "[CPF]";
pub const CNPJ_MASCARADO: &str = "[CNPJ]";
pub const CHAVE_PIX: &str = "[CHAVE-PIX]";
pub const ID_PIX: &str = "[ID-PIX]";
pub const CONTA_MASCARADA: &str = "[CONTA]";
pub const AGENCIA_MASCARADA: &str = "[AGENCIA]";

/// Não troca o número que é um valor em reais ("conta 1.500,00"): a vírgula com dois dígitos
/// logo depois o denuncia.
fn eh_valor(texto: &str, fim: usize) -> bool {
    let resto = texto.get(fim..).unwrap_or("");
    let mut c = resto.chars();
    c.next() == Some(',') && c.next().is_some_and(|d| d.is_ascii_digit())
}

fn trocar_com_rotulo(texto: &str, padrao: &Regex, mascara: &'static str) -> String {
    let mut saida = String::with_capacity(texto.len());
    let mut ultimo = 0;
    for c in padrao.captures_iter(texto) {
        let todo = c.get(0).expect("grupo 0");
        saida.push_str(&texto[ultimo..todo.start()]);
        if eh_valor(texto, todo.end()) {
            saida.push_str(todo.as_str());
        } else {
            let rotulo = c.get(1).map_or("", |g| g.as_str());
            saida.push_str(rotulo);
            saida.push(' ');
            saida.push_str(mascara);
        }
        ultimo = todo.end();
    }
    saida.push_str(&texto[ultimo..]);
    saida
}

fn trocar(texto: &str, padrao: &Regex, mascara: &str) -> String {
    padrao
        .replace_all(texto, |_: &Captures<'_>| mascara.to_owned())
        .into_owned()
}

/// Mascara o texto livre (a ordem, o texto de um documento, a saída de uma ferramenta).
#[must_use]
pub fn mascarar(texto: &str) -> String {
    // A ordem importa: o mais longo e o mais específico primeiro.
    let t = trocar(texto, &ID_DO_PIX, ID_PIX);
    let t = trocar(&t, &CHAVE_ALEATORIA, CHAVE_PIX);
    let t = trocar(&t, &EMAIL, CHAVE_PIX);
    let t = trocar(&t, &CNPJ, CNPJ_MASCARADO);
    let t = trocar(&t, &CPF_FORMATADO, CPF);
    let t = trocar(&t, &TELEFONE, CHAVE_PIX);
    let t = trocar(&t, &CPF_SEM_FORMATO, CPF);
    let t = trocar_com_rotulo(&t, &AGENCIA, AGENCIA_MASCARADA);
    let t = trocar_com_rotulo(&t, &CONTA, CONTA_MASCARADA);
    let t = trocar(&t, &AGENCIA_CONTA, CONTA_MASCARADA);
    trocar(&t, &CONTA_COM_DIGITO, CONTA_MASCARADA)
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
    fn e_idempotente() {
        let t = mascarar("cpf 123.456.789-09 e conta 56789-0, fulana@exemplo.com");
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
