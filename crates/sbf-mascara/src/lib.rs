//! A regra única de privacidade do texto livre (ADR-015, spec 18 D10).
//!
//! Antes existiam duas cópias (`sbf-hub::privacidade` e `sbf-rita::ordens::mascara`) que
//! divergiram. Agora há um conjunto de [`Detector`]es e uma função, [`mascarar`]; o
//! [`Estilo`] só escolhe a marca que fica no lugar do dado.
//!
//! # Padrões (nesta ordem; o mais longo e o mais específico primeiro)
//! 1. ID do Pix: `E` ou `D` mais 31 ou 32 caracteres alfanuméricos.
//! 2. Chave aleatória (UUID).
//! 3. E-mail.
//! 4. CNPJ (14 dígitos, com ou sem pontuação).
//! 5. CPF pontuado (`000.000.000-00`).
//! 6. Telefone brasileiro com hífen (`(31) 98765-4321`, `+55 ...`).
//! 7. CPF cru (11 dígitos).
//! 8. Agência e conta depois da palavra que as nomeia ("agência 1234", "c/c 12345-6"),
//!    agência/conta (`1234/56789-0`) e conta com dígito (`12345-6`).
//! 9. Qualquer outra sequência de 9 ou mais dígitos, com `.`, `-`, `/`, espaço ou
//!    parênteses entre eles.
//!
//! # Exceções (ficam como estão)
//! - Datas (`2026-12-05`, `05/12/2026`) e ids internos (`rec_0123456789abcdef`), mesmo
//!   coladas a outros números.
//! - Números de até 8 dígitos.
//! - **Valores em reais**: uma regra só, a mais segura das duas que existiam. Um número é
//!   valor se (a) tem a forma de dinheiro, ou seja, só dígitos até 8 ou milhares separados
//!   por ponto (`1.234`, `123.456.789`), e (b) vem seguido de `,dd` (centavos) ou precedido
//!   de `R$`. Um número só com dígitos e 9 ou mais caracteres NUNCA é valor sem os
//!   centavos: `R$12345678901` é CPF colado ao símbolo e é mascarado; `R$ 123.456.789-09`
//!   também (o hífen tira a forma de dinheiro). `R$ 1.234,56` e `conta 1.500,00` ficam.

use std::sync::LazyLock;

use regex::{Captures, Regex};

/// A marca do estilo [`Estilo::Pontos`].
pub const PONTOS: &str = "•••";

/// O que um padrão detecta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Detector {
    IdDoPix,
    ChaveAleatoria,
    Email,
    Cnpj,
    Cpf,
    Telefone,
    Agencia,
    Conta,
    /// Sequência longa de dígitos que não casou com nada mais específico (inclui conta
    /// sem rótulo).
    NumeroLongo,
}

/// Qual marca fica no lugar do dado.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Estilo {
    /// `•••` para tudo (o que o Hub mostra na Tela).
    Pontos,
    /// `[CPF]`, `[CNPJ]`, `[CHAVE-PIX]`, `[ID-PIX]`, `[CONTA]`, `[AGENCIA]`, `[NUMERO]`
    /// (o que o provedor de IA lê).
    Rotulado,
}

impl Estilo {
    /// A marca de um detector neste estilo. E-mail, telefone e chave aleatória são chaves
    /// Pix (`[CHAVE-PIX]`).
    #[must_use]
    pub fn marca(self, detector: Detector) -> &'static str {
        match self {
            Self::Pontos => PONTOS,
            Self::Rotulado => match detector {
                Detector::IdDoPix => "[ID-PIX]",
                Detector::ChaveAleatoria | Detector::Email | Detector::Telefone => "[CHAVE-PIX]",
                Detector::Cnpj => "[CNPJ]",
                Detector::Cpf => "[CPF]",
                Detector::Agencia => "[AGENCIA]",
                Detector::Conta => "[CONTA]",
                Detector::NumeroLongo => "[NUMERO]",
            },
        }
    }
}

fn re(padrao: &str) -> Regex {
    Regex::new(padrao).expect("expressão fixa")
}

static ID_DO_PIX: LazyLock<Regex> = LazyLock::new(|| re(r"\b[ED][0-9A-Za-z]{31,32}\b"));
static CHAVE_ALEATORIA: LazyLock<Regex> = LazyLock::new(|| {
    re(r"\b[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12}\b")
});
static EMAIL: LazyLock<Regex> =
    LazyLock::new(|| re(r"[A-Za-z0-9._%+\-]+@[A-Za-z0-9\-]+(?:\.[A-Za-z0-9\-]+)+"));
static CNPJ: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{2}\.?\d{3}\.?\d{3}/?\d{4}-?\d{2}\b"));
static CPF_PONTUADO: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{3}\.\d{3}\.\d{3}-\d{2}\b"));
static CPF_CRU: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{11}\b"));
static TELEFONE: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?:\+55\s?)?\(?\b\d{2}\)?\s?9?\d{4}-\d{4}\b"));
/// Grupo 1: a palavra; grupo 2: o número.
static AGENCIA: LazyLock<Regex> =
    LazyLock::new(|| re(r"(?i)\b(ag[eê]ncia|ag\.?)\s*(?:n[ºo°.]\s*)?[:\-]?\s*(\d[\d.\-]{2,}\d)"));
static CONTA: LazyLock<Regex> = LazyLock::new(|| {
    re(
        r"(?i)\b(conta(?:\s+corrente|\s+poupan[cç]a)?|c/c|cc)\b\s*(?:n[ºo°.]\s*)?[:\-]?\s*(\d[\d.\-]{2,}\d)",
    )
});
/// `1234/12345-6`: agência e conta juntas.
static AGENCIA_CONTA: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{3,5}\s?/\s?\d{4,12}-?\d\b"));
/// Número de conta com dígito: `12345-6`.
static CONTA_COM_DIGITO: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{5,12}-\d\b"));
static NUMERO_LONGO: LazyLock<Regex> = LazyLock::new(|| re(r"\(?\d(?:(?:[.\-/ ]|\) | \()?\d)*"));

static DATA_ISO: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{4}-\d{2}-\d{2}\b"));
static DATA_BR: LazyLock<Regex> = LazyLock::new(|| re(r"\b\d{1,2}/\d{1,2}/\d{2,4}\b"));
static ID_INTERNO: LazyLock<Regex> = LazyLock::new(|| re(r"\b[a-z]{2,5}_[0-9a-f]{16}\b"));
static CENTAVOS: LazyLock<Regex> = LazyLock::new(|| re(r"^,\d{2}(?:\D|$)"));
static FORMA_DE_DINHEIRO: LazyLock<Regex> =
    LazyLock::new(|| re(r"^(?:\d{1,3}(?:\.\d{3})*|\d{1,8})$"));

/// Quantos dígitos tornam uma sequência sensível.
const MINIMO_DE_DIGITOS: usize = 9;

const ABRE: char = '\u{E000}';
const FECHA: char = '\u{E001}';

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

/// A regra única dos valores em reais (ver a documentação do crate).
fn eh_valor_em_reais(texto: &str, inicio: usize, fim: usize) -> bool {
    let numero = &texto[inicio..fim];
    if !FORMA_DE_DINHEIRO.is_match(numero) {
        return false;
    }
    let com_centavos = CENTAVOS.is_match(&texto[fim..]);
    let depois_de_reais = texto[..inicio]
        .trim_end_matches([' ', '\u{a0}'])
        .ends_with("R$");
    com_centavos || depois_de_reais
}

fn trocar(texto: &str, padrao: &Regex, marca: &str) -> String {
    padrao.replace_all(texto, marca).into_owned()
}

/// Troca o número (grupo 2) que vem depois de uma palavra (grupo 1), mantendo a palavra.
fn trocar_com_palavra(texto: &str, padrao: &Regex, marca: &str) -> String {
    let mut saida = String::with_capacity(texto.len());
    let mut ultimo = 0;
    for c in padrao.captures_iter(texto) {
        let todo = c.get(0).expect("grupo 0");
        let numero = c.get(2).expect("grupo 2");
        saida.push_str(&texto[ultimo..todo.start()]);
        if eh_valor_em_reais(texto, numero.start(), numero.end()) {
            saida.push_str(todo.as_str());
        } else {
            saida.push_str(c.get(1).map_or("", |g| g.as_str()));
            saida.push(' ');
            saida.push_str(marca);
        }
        ultimo = todo.end();
    }
    saida.push_str(&texto[ultimo..]);
    saida
}

fn trocar_numeros_longos(texto: &str, marca: &str) -> String {
    let mut saida = String::with_capacity(texto.len());
    let mut ultimo = 0;
    for m in NUMERO_LONGO.find_iter(texto) {
        saida.push_str(&texto[ultimo..m.start()]);
        let digitos = m.as_str().chars().filter(char::is_ascii_digit).count();
        if digitos >= MINIMO_DE_DIGITOS && !eh_valor_em_reais(texto, m.start(), m.end()) {
            saida.push_str(marca);
        } else {
            saida.push_str(m.as_str());
        }
        ultimo = m.end();
    }
    saida.push_str(&texto[ultimo..]);
    saida
}

/// Mascara o texto livre no estilo pedido. Idempotente.
#[must_use]
pub fn mascarar(texto: &str, estilo: Estilo) -> String {
    let (protegido, guardados) = proteger(texto);
    let m = |d| estilo.marca(d);
    let t = trocar(&protegido, &ID_DO_PIX, m(Detector::IdDoPix));
    let t = trocar(&t, &CHAVE_ALEATORIA, m(Detector::ChaveAleatoria));
    let t = trocar(&t, &EMAIL, m(Detector::Email));
    let t = trocar(&t, &CNPJ, m(Detector::Cnpj));
    let t = trocar(&t, &CPF_PONTUADO, m(Detector::Cpf));
    let t = trocar(&t, &TELEFONE, m(Detector::Telefone));
    let t = trocar(&t, &CPF_CRU, m(Detector::Cpf));
    let t = trocar_com_palavra(&t, &AGENCIA, m(Detector::Agencia));
    let t = trocar_com_palavra(&t, &CONTA, m(Detector::Conta));
    let t = trocar(&t, &AGENCIA_CONTA, m(Detector::Conta));
    let t = trocar(&t, &CONTA_COM_DIGITO, m(Detector::Conta));
    let t = trocar_numeros_longos(&t, m(Detector::NumeroLongo));
    restaurar(&t, &guardados)
}

#[cfg(test)]
mod testes {
    use super::*;

    fn p(t: &str) -> String {
        mascarar(t, Estilo::Pontos)
    }
    fn r(t: &str) -> String {
        mascarar(t, Estilo::Rotulado)
    }

    #[test]
    fn cada_detector_nos_dois_estilos() {
        let id32 = "E12345678202612011230abcdEFGH123";
        let casos = [
            (
                "Fulano (PIX 12345678901)",
                "Fulano (PIX •••)",
                "Fulano (PIX [CPF])",
            ),
            ("CPF 123.456.789-01 ok", "CPF ••• ok", "CPF [CPF] ok"),
            ("CNPJ 12.345.678/0001-90.", "CNPJ •••.", "CNPJ [CNPJ]."),
            ("cnpj 12345678000195", "cnpj •••", "cnpj [CNPJ]"),
            (
                "tel (31) 98765-4321 fim",
                "tel ••• fim",
                "tel [CHAVE-PIX] fim",
            ),
            ("tel +55 31 98888-7777", "tel •••", "tel [CHAVE-PIX]"),
            ("tel 31 98765 4321 fim", "tel ••• fim", "tel [NUMERO] fim"),
            ("tel 31987654321", "tel •••", "tel [CPF]"),
            ("a fulano@exemplo.com.br b", "a ••• b", "a [CHAVE-PIX] b"),
            (
                "chave 123e4567-e89b-12d3-a456-426614174000 x",
                "chave ••• x",
                "chave [CHAVE-PIX] x",
            ),
            (&format!("id {id32} x"), "id ••• x", "id [ID-PIX] x"),
            (
                "id D12345678202612011230abcdEFGH123",
                "id •••",
                "id [ID-PIX]",
            ),
            (
                "id E18236120202612011234abcdef0123xZ x",
                "id ••• x",
                "id [ID-PIX] x",
            ),
            (
                "agência 1234 conta 56789-0",
                "agência ••• conta •••",
                "agência [AGENCIA] conta [CONTA]",
            ),
            (
                "Ag.: 0001 C/C 123456-7",
                "Ag. ••• C/C •••",
                "Ag. [AGENCIA] C/C [CONTA]",
            ),
            ("1234/56789-0", "•••", "[CONTA]"),
            ("ref 1234.5678/90", "ref •••", "ref [NUMERO]"),
            ("pix 1234567890123456", "pix •••", "pix [NUMERO]"),
        ];
        for (entrada, pontos, rotulado) in casos {
            assert_eq!(p(entrada), pontos, "pontos: {entrada}");
            assert_eq!(r(entrada), rotulado, "rotulado: {entrada}");
        }
    }

    #[test]
    fn cpf_cru_e_com_parenteses_no_ddd() {
        assert_eq!(p("cpf 12345678909."), "cpf •••.");
        assert_eq!(r("Beltrano PIX 12345678901)"), "Beltrano PIX [CPF])");
    }

    #[test]
    fn valores_em_reais_ficam() {
        for t in [
            "R$ 1.234,56",
            "R$ 12.345.678,90",
            "R$ 123.456.789,00",
            "R$ 150",
            "conta 1.500,00",
            "conta 150,00",
            "conta de luz 150,00",
            "Paguei R$ 1.500,00 no centro LG",
        ] {
            assert_eq!(p(t), t, "{t}");
            assert_eq!(r(t), t, "{t}");
        }
    }

    #[test]
    fn cpf_colado_a_reais_nao_vaza() {
        assert_eq!(p("R$12345678901"), "R$•••");
        assert_eq!(p("R$ 123.456.789-09"), "R$ •••");
        assert_eq!(p("R$ 12.345.678/0001-90"), "R$ •••");
        // Sem centavos e sem R$, o grupo de milhares é número e não valor.
        assert_eq!(p("ref 123.456.789"), "ref •••");
        assert_eq!(p("12345678901,50"), "•••,50");
    }

    #[test]
    fn datas_ids_internos_e_numeros_curtos_ficam() {
        for t in [
            "vence 05/12 e 05/12/2026 e 2026-12-05",
            "2026-12-01 15000 centavos",
            "parcela 3/12",
            "rec_0123456789abcdef:2026-12",
            "12345678",
            "Diarista",
            "Aluguel · 150",
            "falta 15000 de 20000",
        ] {
            assert_eq!(p(t), t, "{t}");
            assert_eq!(r(t), t, "{t}");
        }
    }

    #[test]
    fn e_idempotente_nos_dois_estilos() {
        let t = "cpf 123.456.789-09 e conta 56789-0, fulana@exemplo.com, pix 12345678901";
        for estilo in [Estilo::Pontos, Estilo::Rotulado] {
            let uma = mascarar(t, estilo);
            assert_eq!(mascarar(&uma, estilo), uma);
        }
    }
}
