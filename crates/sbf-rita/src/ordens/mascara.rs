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

/// ID do Pix: `E` (ou `D`, devolução) mais ISPB (8), data e hora (12) e 11 caracteres, 32 no
/// total (`E18236120202612011234abcdef01`); aceita um a mais, que alguns bancos imprimem.
static ID_DO_PIX: LazyLock<Regex> = LazyLock::new(|| re(r"\b[ED][0-9A-Za-z]{31,32}\b"));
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

/// Datas (`2026-12-01`, `05/12/2026`): ficam, mesmo coladas a outros números.
static DATA_ISO: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{4}-\d{2}-\d{2}\b"));
static DATA_BR: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{1,2}/\d{1,2}/\d{2,4}\b"));
/// Ids internos (`rec_0123456789abcdef`): hexadecimais podem ter nove dígitos seguidos por
/// acaso e o modelo precisa devolvê-los inteiros.
static ID_INTERNO: LazyLock<Regex> = LazyLock::new(|| re(r"\b[a-z]{2,5}_[0-9a-f]{16}\b"));
/// Qualquer sequência de dígitos, com ou sem ponto, traço, barra ou espaço entre eles.
static NUMERO_LONGO: LazyLock<Regex> = LazyLock::new(|| re(r"\d(?:[.\-/ ]?\d)*"));

/// A partir de quantos dígitos um número é tratado como CPF, CNPJ, telefone ou conta.
const DIGITOS_DO_NUMERO_LONGO: usize = 9;

/// O que o provedor lê no lugar de cada dado.
pub const CPF: &str = "[CPF]";
pub const CNPJ_MASCARADO: &str = "[CNPJ]";
pub const CHAVE_PIX: &str = "[CHAVE-PIX]";
pub const ID_PIX: &str = "[ID-PIX]";
pub const CONTA_MASCARADA: &str = "[CONTA]";
pub const AGENCIA_MASCARADA: &str = "[AGENCIA]";
pub const NUMERO: &str = "[NUMERO]";

const ABRE: char = '\u{E000}';
const FECHA: char = '\u{E001}';

/// Troca o que deve ficar por marcas que nenhuma outra regra toca; devolve o texto e o que foi
/// guardado.
fn proteger(texto: &str) -> (String, Vec<String>) {
    let mut guardados: Vec<String> = Vec::new();
    let mut t = texto.to_owned();
    for padrao in [&*ID_INTERNO, &*DATA_ISO, &*DATA_BR] {
        t = padrao
            .replace_all(&t, |c: &Captures<'_>| {
                guardados.push(c[0].to_owned());
                format!("{ABRE}{}{FECHA}", guardados.len() - 1)
            })
            .into_owned();
    }
    (t, guardados)
}

fn restaurar(texto: &str, guardados: &[String]) -> String {
    let mut t = texto.to_owned();
    for (i, g) in guardados.iter().enumerate() {
        t = t.replace(&format!("{ABRE}{i}{FECHA}"), g);
    }
    t
}

/// Qualquer número de nove dígitos ou mais, não importa a pontuação. Não toca em valores em
/// reais (`1.234,56`: a vírgula com dois decimais denuncia) nem nos números curtos.
fn trocar_numeros_longos(texto: &str) -> String {
    let mut saida = String::with_capacity(texto.len());
    let mut ultimo = 0;
    for m in NUMERO_LONGO.find_iter(texto) {
        saida.push_str(&texto[ultimo..m.start()]);
        let digitos = m.as_str().chars().filter(char::is_ascii_digit).count();
        if digitos >= DIGITOS_DO_NUMERO_LONGO && !eh_valor(texto, m.end()) {
            saida.push_str(NUMERO);
        } else {
            saida.push_str(m.as_str());
        }
        ultimo = m.end();
    }
    saida.push_str(&texto[ultimo..]);
    saida
}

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
    let (protegido, guardados) = proteger(texto);
    let t = mascarar_protegido(&protegido);
    restaurar(&t, &guardados)
}

fn mascarar_protegido(texto: &str) -> String {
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
    let t = trocar(&t, &CONTA_COM_DIGITO, CONTA_MASCARADA);
    trocar_numeros_longos(&t)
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
