//! Separa o gasto do dinheiro andando entre contas do próprio titular (porte de
//! `pluggy-normalizar.ts`) e dá um nome curto ao fornecedor.
//!
//! - Aplicação e resgate de **poupança integrada** são `transferencia_interna`: os dois lados
//!   aparecem e se anulam. `investimento` fica para produto fora das contas (CDB, fundo).
//! - Fatura de cartão paga: o lado da conta e o do cartão viram `pagamento_fatura`; o gasto já
//!   está nas compras.
//! - Transferência para o próprio titular é `transferencia_interna` nos dois lados. Além do
//!   dono que o banco informa, valem os apelidos aprendidos do que o inventário já reconhece
//!   (veja [`Titular::aprender`]).
//! - IOF, juros, multa e tarifa seguem como estão: são custo.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use regex::Regex;
use unicode_normalization::UnicodeNormalization as _;

/// Uma expressão fixa do código. As daqui são testadas; uma inválida não casa com nada.
fn re(padrao: &str) -> Option<Regex> {
    Regex::new(padrao).ok()
}

macro_rules! regexes {
    ($($nome:ident = $padrao:expr;)*) => {
        $(static $nome: LazyLock<Option<Regex>> = LazyLock::new(|| re($padrao));)*
    };
}

fn casa(r: &Option<Regex>, texto: &str) -> bool {
    r.as_ref().is_some_and(|r| r.is_match(texto))
}

/// Tira todas as ocorrências.
fn tirar_todos(r: &Option<Regex>, texto: &str) -> String {
    match r {
        Some(r) => r.replace_all(texto, " ").into_owned(),
        None => texto.to_owned(),
    }
}

/// Tira a primeira ocorrência.
fn tirar(r: &Option<Regex>, texto: String) -> String {
    match r {
        Some(r) => r.replace(&texto, "").into_owned(),
        None => texto,
    }
}

/// Maiúsculas, sem acento, espaços colapsados.
#[must_use]
pub fn limpar(texto: &str) -> String {
    static MARCA: LazyLock<Option<Regex>> = LazyLock::new(|| re(r"\p{Diacritic}"));
    let decomposto: String = texto.nfd().collect();
    let sem = match MARCA.as_ref() {
        Some(r) => r.replace_all(&decomposto, "").into_owned(),
        None => decomposto,
    };
    sem.to_uppercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Como reconhecer o próprio titular.
#[derive(Debug, Default)]
pub struct Titular {
    padroes: Vec<Regex>,
    /// Os sobrenomes dos donos (ou, sem dono, dos `padroes`), para aprender apelidos.
    sobrenomes: HashSet<String>,
    aprendidos: HashSet<String>,
}

/// Quantas transferências internas com o mesmo nome para ele valer como apelido.
const MINIMO_PARA_APRENDER: usize = 2;

/// As palavras de um nome que servem de sobrenome: sem o primeiro, partículas e sufixos.
fn sobrenomes_de<'a>(palavras: impl Iterator<Item = &'a str>) -> impl Iterator<Item = String> {
    palavras
        .skip(1)
        .filter(|p| {
            p.len() > 2 && !["DAS", "DOS", "NETO", "FILHO", "JUNIOR", "SOBRINHO"].contains(p)
        })
        .map(str::to_owned)
}

/// O nome que a descrição (já limpa) de uma transferência entre pessoas traz: "Pix recebido de
/// X", "Transferência enviada para X". Sem nome na descrição, vale o `fornecedor` (a
/// contraparte). `None` para o que não é Pix nem transferência (poupança, aplicação...).
fn nome_na_transferencia(desc: &str, fornecedor: &str) -> Option<String> {
    if !casa(&TRANSFERENCIA, desc) {
        return None;
    }
    let resto = tirar(
        &PARA_OU_DE,
        contraparte(&tirar(&PIX_SEM_DESTINO, desc.to_owned())),
    );
    let nome = if resto.is_empty() {
        fornecedor.to_owned()
    } else {
        resto
    };
    (!nome.is_empty() && !casa(&SO_BANCO, &nome)).then_some(nome)
}

impl Titular {
    /// Os `padroes` do `pluggy.json` (sobre o nome limpo, inteiro) mais os donos que o banco
    /// informa: o primeiro e o último nome, com o que houver no meio.
    ///
    /// # Errors
    /// Um padrão que não é expressão regular.
    pub fn novo<'a>(
        padroes: &[String],
        donos: impl IntoIterator<Item = &'a str>,
    ) -> Result<Self, String> {
        let mut todos = Vec::new();
        for p in padroes {
            todos.push(Regex::new(&format!("^(?:{p})$")).map_err(|_| "titular inválido")?);
        }
        let mut sobrenomes = HashSet::new();
        for dono in donos {
            let nome = limpar(dono);
            let palavras: Vec<&str> = nome.split(' ').collect();
            sobrenomes.extend(sobrenomes_de(palavras.iter().copied()));
            if let [primeiro, .., ultimo] = palavras.as_slice() {
                let p = format!(
                    r"^{}(?:\s+\w+)*\s+{}$",
                    regex::escape(primeiro),
                    regex::escape(ultimo)
                );
                todos.extend(Regex::new(&p));
            }
        }
        if sobrenomes.is_empty() {
            for p in padroes {
                // Tira os escapes (`\s`, `\w`) e fica com as palavras.
                let sem = tirar_todos(&ESCAPE, p);
                sobrenomes.extend(sobrenomes_de(
                    sem.split(|c: char| !c.is_alphabetic())
                        .filter(|w| !w.is_empty()),
                ));
            }
        }
        Ok(Self {
            padroes: todos,
            sobrenomes,
            aprendidos: HashSet::new(),
        })
    }

    /// Aprende apelidos com os movimentos `(descrição, contraparte)` que **já** são
    /// transferência interna: o nome precisa aparecer em ao menos dois e ter um sobrenome do
    /// titular. Devolve se aprendeu algum nome novo.
    pub fn aprender<'a>(&mut self, internos: impl IntoIterator<Item = (&'a str, &'a str)>) -> bool {
        let mut vistos: HashMap<String, usize> = HashMap::new();
        for (descricao, fornecedor) in internos {
            if let Some(nome) = nome_na_transferencia(&limpar(descricao), &limpar(fornecedor)) {
                *vistos.entry(nome).or_default() += 1;
            }
        }
        let antes = self.aprendidos.len();
        for (nome, vezes) in vistos {
            if vezes >= MINIMO_PARA_APRENDER
                && !self.e(&nome)
                && nome.split(' ').any(|p| self.sobrenomes.contains(p))
            {
                self.aprendidos.insert(nome);
            }
        }
        self.aprendidos.len() > antes
    }

    /// O nome (já limpo) é do titular?
    #[must_use]
    pub fn e(&self, nome_limpo: &str) -> bool {
        self.aprendidos.contains(nome_limpo) || self.padroes.iter().any(|r| r.is_match(nome_limpo))
    }
}

/// O que se sabe do movimento.
#[derive(Debug, Clone, Copy)]
pub struct Movimento<'a> {
    pub descricao: Option<&'a str>,
    /// O fornecedor, ou a contraparte na falta dele.
    pub fornecedor: Option<&'a str>,
    pub valor_centavos: i64,
}

/// O resultado. `tipo: None` é não reclassificar.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Classificacao {
    pub tipo: Option<&'static str>,
    pub fornecedor: Option<String>,
}

regexes! {
    TRANSFERENCIA = r"^(?:PIX (?:ENVIADO|RECEBIDO)|TRANSFERENCIA (?:ENVIADA|RECEBIDA))\b";
    PIX_SEM_DESTINO = r"^PIX (?:ENVIADO|RECEBIDO)$";
    PARA_OU_DE = r"^(?:PARA|DE)\s+";
    ESCAPE = r"\\.";
    CONTRAPARTE = r"^(?:PIX (?:RECEBIDO|ENVIADO)(?: C6)? (?:DE|PARA)|TRANSFERENCIA (?:ENVIADA|RECEBIDA)(?: PELO PIX)?)[\s|]*";
    GENERICA = r"^(?:PIX (?:ENVIADO|RECEBIDO)$|(?:DEB|CRED) PIX |COMPRA CARTAO DEBITO$|COMPRA NO DEBITO$|DEBITO DE CARTAO$|DEB AUT$|PAG BOLETO IBC$|PAGAMENTO DE BOLETO$|PAGAMENTO BOLETO\b|PAGAMENTO EFETUADO$|TRANSFERENCIA (?:ENVIADA|RECEBIDA)(?: PELO PIX)?$|CHEQUE |SAQUE |DEPOSITO )";
    SO_BANCO = r"^(?:CAIXA ECONOMICA FEDERAL|BANCO .*|NU PAGAMENTOS.*|PAYPAL DO BRASIL.*|CAIXA CARTOES.*)$";
    PREFIXO_BANCARIO = r"^(?:DEBITO|DEB|PAGAMENTO BOLETO|PAG BOLETO IBC|TRANSFERENCIA ENVIADA)\b";
    SO_NUMERO = r"^\d+$";
    ROTULO = r"^(?:PAYPAL|COMPRA|PAGAMENTO)$";
    COLUNAS = r"\s{2,}";
    PAIS_NO_FIM = r"(?:^|\s)(?:BRA|USA|NLD|IRL|GBR|CAN|DEU|FRA|PRT|ESP|SGP|LUX|ARG|URY|CHL|CYM)$";
    TIRAR_PAIS = r"\s+(?:BRA|USA|NLD|IRL|GBR|CAN|DEU|FRA|PRT|ESP|SGP|LUX|ARG|URY|CHL|CYM)$";
    TIRAR_CIDADE = r"\s+(?:SAN FRANCISCO|SAO PAULO|BRASILIA|AGUAS CLARAS|TAGUATINGA|OSASCO|GOIANIA|RIO DE JANEIRO|BELO HORIZONTE|AMSTERDAM|DUBLIN|LONDON|CAMPINAS|CURITIBA|SALVADOR|SAN JOSE)$";
    INTERMEDIARIO = r"^(?:PAYPAL|DL|MP|PG|IZ|SUMUP|PAGSEGURO)\s*\*\s*";
    BASE_DE_CNPJ = r"^\d{2}\.\d{3}\.\d{3}\s+";
    PENDENTE = r"\*?\s*PENDING\b";
    PARCELA = r"\bPARC(?:ELA)?\s*\d{1,2}\s*(?:/|DE)\s*\d{1,2}\b";
    FRACAO_NO_FIM = r"\s\(?\d{1,2}/\d{1,2}\)?$";
    ID_NO_FIM = r"[\s*#-]+\d{6,}$";
    SO_ID = r"^\d{6,}[A-Z]*\s*$";
    SOCIETARIO = r"\s+(?:LTDA|EIRELI|S\.?/?A\.?|ME|EPP|MEI)\.?$";
    ASTERISCO_NO_FIM = r"\s*\*\s*$";
    PAGAMENTO_NO_CARTAO = r"^(?:PAGAMENTO RECEBIDO$|INCLUSAO DE PAGAMENTO)";
    DEBITO_DE_FATURA = r"^(?:PGTO|PAGTO|PAG) FAT\b";
    BANCO_DO_CARTAO = r"BANCO C6";
    SO_CARTAO = r"^(?:C6 BANK|PIX ENVIADO)$";
    POUPANCA = r"^(?:APLICACAO|RESGATE) POUPANCA";
    ROLAGEM = r"^(?:SALDO EM|CREDITO DE) (?:ATRASO|ROTATIVO)$";
    INVESTIMENTO = r"^(?:APLICACAO|RESGATE|APLIC|RESG)\b.*\b(?:CDB|LCI|LCA|RDB|FUNDO|FI|TESOURO|ACOES|PREVIDENCIA)\b";
    DEVOLUCAO = r"^(?:DEVOLUCAO|DEV VAL|ESTORNO)\b";
    IOF = r"^IOF\b";
    JUROS = r"\bJUROS\b|^MULTA\b";
}

/// Marca conhecida e o nome curto, sobre descrição e fornecedor juntos.
static APELIDOS: LazyLock<Vec<(Regex, &'static str)>> = LazyLock::new(|| {
    [
        (r"\bUBER\b|UBERRIDES", "UBER"),
        (r"DIGITALOCEA", "DIGITALOCEAN"),
        (r"ANTHROPIC|CLAUDE\.?AI", "ANTHROPIC"),
        (r"OPENAI|CHATGPT", "OPENAI"),
        (r"\bGITHUB\b", "GITHUB"),
        (r"APPLE\.COM|APPLE COMPUTER", "APPLE"),
        (r"GOOGLE (?:YOUTUBE|ONE|PLAY|CLOUD)|GOOGLE BRASIL", "GOOGLE"),
        (r"BEHONEST", "BEHONEST"),
        (r"FOLHA ?DE ?S ?PAULO|FOLHA DA MANHA", "FOLHA DE S.PAULO"),
        (r"NEOENERGIA", "NEOENERGIA"),
        (r"FUNCEF", "FUNCEF"),
        (r"TELEFONICA BRASIL", "VIVO"),
    ]
    .into_iter()
    .filter_map(|(p, nome)| Some((re(p)?, nome)))
    .collect()
});

/// "Pix recebido de X" → "X".
fn contraparte(descricao: &str) -> String {
    tirar(&CONTRAPARTE, descricao.to_owned()).trim().to_owned()
}

/// Tira cidade e país do fim, parcela, ids e sufixo societário. Texto já limpo.
#[must_use]
pub fn limpar_nome_comercial(bruto: &str) -> String {
    let mut t = bruto.to_owned();
    // Colunas do extrato de cartão: "NOME      CIDADE    PAIS".
    let partes: Vec<&str> = COLUNAS
        .as_ref()
        .map_or_else(|| vec![bruto], |r| r.split(bruto).collect());
    if partes.len() >= 2 && casa(&PAIS_NO_FIM, &t) {
        t = partes[0].to_owned();
    }
    for r in [
        &TIRAR_PAIS,
        &TIRAR_CIDADE,
        &INTERMEDIARIO,
        &BASE_DE_CNPJ,
        &PENDENTE,
        &PARCELA,
        &FRACAO_NO_FIM,
        &ID_NO_FIM,
        &SO_ID,
        &SOCIETARIO,
        &ASTERISCO_NO_FIM,
    ] {
        t = tirar(r, t);
    }
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn nao_vazio(t: String) -> Option<String> {
    (!t.is_empty()).then_some(t)
}

fn nome_comercial(desc: &str, forn: &str) -> Option<String> {
    let junto = format!("{desc} {forn}");
    if let Some((_, nome)) = APELIDOS.iter().find(|(r, _)| r.is_match(&junto)) {
        return Some((*nome).to_owned());
    }
    let generica = casa(&GENERICA, desc);
    let util = !forn.is_empty() && !casa(&SO_BANCO, forn);
    let do_fornecedor = || nao_vazio(limpar_nome_comercial(forn));
    if util && (generica || casa(&PREFIXO_BANCARIO, desc)) {
        return do_fornecedor();
    }
    if generica {
        return None;
    }
    let mut d = contraparte(desc);
    // "DEBITO X" e "DEB X", menos "DEB PIX", "DEB AUT" e "DEBITO DE CARTAO".
    if let Some(resto) = d.strip_prefix("DEBITO ").or_else(|| d.strip_prefix("DEB "))
        && !["PIX", "AUT", "DE CARTAO"]
            .iter()
            .any(|p| resto.starts_with(p))
    {
        d = resto.to_owned();
    }
    let d = limpar_nome_comercial(&d);
    if d.is_empty() || casa(&SO_NUMERO, &d) {
        return if util { do_fornecedor() } else { None };
    }
    if util && casa(&ROTULO, &d) {
        return do_fornecedor();
    }
    Some(d)
}

/// Classifica um movimento.
#[must_use]
pub fn classificar(m: Movimento<'_>, titular: &Titular) -> Classificacao {
    let desc = limpar(m.descricao.unwrap_or_default());
    let forn = limpar(m.fornecedor.unwrap_or_default());
    if desc.is_empty() && forn.is_empty() {
        return Classificacao::default();
    }
    let interno = |tipo| Classificacao {
        tipo: Some(tipo),
        fornecedor: None,
    };
    let saiu = m.valor_centavos < 0;
    let entrou = m.valor_centavos > 0;

    if entrou && casa(&PAGAMENTO_NO_CARTAO, &desc) {
        return interno("pagamento_fatura");
    }
    if saiu
        && (desc == "PAGAMENTO DE FATURA"
            || casa(&DEBITO_DE_FATURA, &desc)
            || (casa(&BANCO_DO_CARTAO, &forn) && casa(&SO_CARTAO, &desc)))
    {
        return interno("pagamento_fatura");
    }
    // Poupança integrada e a rolagem de saldo do cartão (o par se anula).
    if casa(&POUPANCA, &desc) || casa(&ROLAGEM, &desc) {
        return interno("transferencia_interna");
    }
    if casa(&INVESTIMENTO, &desc) {
        return interno("investimento");
    }
    let na_transferencia = nome_na_transferencia(&desc, &forn).unwrap_or_default();
    if [
        contraparte(&desc).as_str(),
        na_transferencia.as_str(),
        forn.as_str(),
    ]
    .iter()
    .any(|c| !c.is_empty() && titular.e(c))
    {
        return interno("transferencia_interna");
    }
    let nome = nome_comercial(&desc, &forn);
    if entrou && casa(&DEVOLUCAO, &desc) {
        return Classificacao {
            tipo: Some("estorno"),
            fornecedor: nome,
        };
    }
    let fornecedor = if casa(&IOF, &desc) {
        Some("IOF".to_owned())
    } else if casa(&JUROS, &desc) {
        Some("JUROS E MULTAS".to_owned())
    } else {
        nome
    };
    Classificacao {
        tipo: None,
        fornecedor,
    }
}

#[cfg(test)]
mod testes {
    use super::*;

    fn titular() -> Titular {
        Titular::novo(
            &[r"APELIDO\s+SOBRENOME".to_owned()],
            ["Fulano Meio Sobrenome"],
        )
        .expect("titular")
    }

    fn classificado(desc: &str, forn: Option<&str>, valor: i64) -> Classificacao {
        classificar(
            Movimento {
                descricao: Some(desc),
                fornecedor: forn,
                valor_centavos: valor,
            },
            &titular(),
        )
    }

    fn tipo(desc: &str, forn: Option<&str>, valor: i64) -> Option<&'static str> {
        classificado(desc, forn, valor).tipo
    }

    fn fornecedor(desc: &str, forn: Option<&str>) -> Option<String> {
        classificado(desc, forn, -100).fornecedor
    }

    #[test]
    fn todas_as_expressoes_compilam() {
        for r in [
            &CONTRAPARTE,
            &GENERICA,
            &SO_BANCO,
            &PREFIXO_BANCARIO,
            &SO_NUMERO,
            &ROTULO,
            &COLUNAS,
            &PAIS_NO_FIM,
            &TIRAR_PAIS,
            &TIRAR_CIDADE,
            &INTERMEDIARIO,
            &BASE_DE_CNPJ,
            &PENDENTE,
            &PARCELA,
            &FRACAO_NO_FIM,
            &ID_NO_FIM,
            &SO_ID,
            &SOCIETARIO,
            &ASTERISCO_NO_FIM,
            &PAGAMENTO_NO_CARTAO,
            &DEBITO_DE_FATURA,
            &BANCO_DO_CARTAO,
            &SO_CARTAO,
            &POUPANCA,
            &ROLAGEM,
            &INVESTIMENTO,
            &DEVOLUCAO,
            &IOF,
            &JUROS,
        ] {
            assert!(r.is_some());
        }
        assert_eq!(APELIDOS.len(), 12);
        assert_eq!(
            limpar("  Transferência   à vista "),
            "TRANSFERENCIA A VISTA"
        );
    }

    #[test]
    fn poupanca_investimento_e_fatura() {
        assert_eq!(
            tipo("APLICACAO POUPANCA INTEGR", None, -1),
            Some("transferencia_interna")
        );
        assert_eq!(
            tipo("RESGATE POUPANCA INTEGRAD", None, 1),
            Some("transferencia_interna")
        );
        assert_eq!(tipo("APLICACAO CDB DI", None, -1), Some("investimento"));
        assert_eq!(
            tipo("Pagamento de fatura", None, -1),
            Some("pagamento_fatura")
        );
        assert_eq!(
            tipo("PGTO FAT CARTAO X", None, -1),
            Some("pagamento_fatura")
        );
        assert_eq!(
            tipo("C6 BANK", Some("BANCO C6 S.A."), -1),
            Some("pagamento_fatura")
        );
        assert_eq!(
            tipo("Pagamento recebido", None, 1),
            Some("pagamento_fatura")
        );
        assert_eq!(
            tipo("Inclusao de Pagamento Ciclo Corrente", None, 1),
            Some("pagamento_fatura")
        );
        assert_eq!(
            tipo("Saldo em atraso", None, -1),
            Some("transferencia_interna")
        );
        assert_eq!(
            tipo("Crédito de atraso", None, 1),
            Some("transferencia_interna")
        );
    }

    #[test]
    fn transferencia_para_o_titular_mas_nao_para_homonimo_parcial() {
        for (desc, forn) in [
            ("Transferência enviada", Some("FULANO LIMA SOBRENOME")),
            ("Pix recebido de APELIDO SOBRENOME", None),
            ("Pix enviado para Fulano Sobrenome", None),
            ("Transferência enviada|FULANO MEIO SOBRENOME", None),
        ] {
            assert_eq!(
                tipo(desc, forn, -1),
                Some("transferencia_interna"),
                "{desc}"
            );
        }
        for (desc, forn) in [
            ("PIX ENVIADO", Some("FULANA DA SILVA SOBRENOME")),
            (
                "Pix enviado para 11.222.333 JOSE FULANO SOBRENOME NETO",
                None,
            ),
            ("Pix enviado para Ciclana Sobrenome", None),
        ] {
            assert_eq!(tipo(desc, forn, -1), None, "{desc}");
        }
        assert!(Titular::novo(&["(".to_owned()], []).is_err());
        assert!(
            !Titular::novo(&[], ["Umnome"])
                .expect("um nome só")
                .e("UMNOME")
        );
    }

    #[test]
    fn apelido_se_aprende_com_duas_transferencias_e_um_sobrenome() {
        let mut t = titular();
        let apelido = ("Pix recebido de Fufu Sobrenome", "");
        assert!(!t.aprender([apelido]), "um só não basta");
        assert!(!t.aprender([
            ("Pix enviado para Beltrana Outra", ""),
            ("Pix enviado para Beltrana Outra", ""),
            ("APLICACAO POUPANCA", "Fifi Sobrenome"),
            ("APLICACAO POUPANCA", "Fifi Sobrenome"),
        ]));
        assert!(t.aprender([apelido, ("Transferência enviada para Fufu Sobrenome", "")]));
        assert!(t.e("FUFU SOBRENOME"));
        assert!(!t.e("BELTRANA OUTRA") && !t.e("FIFI SOBRENOME"));
        // Sem nome na descrição vale a contraparte; sem dono, o sobrenome vem do pluggy.json.
        let mut so_config =
            Titular::novo(&[r"APELIDO\s+SOBRENOME".to_owned()], []).expect("titular");
        let generico = ("Pix enviado", "Fufu Sobrenome");
        assert!(so_config.aprender([generico, generico]));
        assert!(so_config.e("FUFU SOBRENOME"));
    }

    #[test]
    fn devolucao_e_estorno_e_custo_fica() {
        assert_eq!(tipo("DEVOLUCAO PIX RECEBIDO", None, 3), Some("estorno"));
        let iof = classificado("IOF de compra internacional", None, -1);
        assert_eq!((iof.tipo, iof.fornecedor.as_deref()), (None, Some("IOF")));
        assert_eq!(
            fornecedor("Juros de atraso", None).as_deref(),
            Some("JUROS E MULTAS")
        );
        assert_eq!(tipo("PIX ENVIADO", Some("LOJA EXEMPLO LTDA"), -1), None);
    }

    #[test]
    fn nome_do_fornecedor() {
        for (desc, forn, esperado) in [
            (
                "MIX EXEMPLO            BRASILIA      BRA",
                None,
                Some("MIX EXEMPLO"),
            ),
            (
                "LOJA AGUAS CLARAS   BRASILIA      BRA",
                None,
                Some("LOJA AGUAS CLARAS"),
            ),
            (
                "OPENAI *CHATGPT SUBSCR SAN FRANCISCO USA",
                Some("Open AI"),
                Some("OPENAI"),
            ),
            ("LOJA EXEMPLO PARC 03/10", None, Some("LOJA EXEMPLO")),
            ("LOJA EXEMPLO 03/10", None, Some("LOJA EXEMPLO")),
            (
                "VINDI  *OFICINA EXEMPLO PARC03/12",
                None,
                Some("VINDI *OFICINA EXEMPLO"),
            ),
            ("PADARIA CENTRAL 123456789", None, Some("PADARIA CENTRAL")),
            (
                "PIX ENVIADO",
                Some("EMPRESA EXEMPLO S.A."),
                Some("EMPRESA EXEMPLO"),
            ),
            (
                "PIX ENVIADO",
                Some("11.222.333 BELTRANA FICTICIA"),
                Some("BELTRANA FICTICIA"),
            ),
            ("PIX ENVIADO", None, None),
            ("DEB PIX CHAVE", None, None),
            ("PAG BOLETO IBC", Some("CAIXA ECONOMICA FEDERAL"), None),
            (
                "PAG BOLETO IBC",
                Some("CONDOMINIO EXEMPLO"),
                Some("CONDOMINIO EXEMPLO"),
            ),
            (
                "DEBITO EXEMPLO",
                Some("FUNDACAO EXEMPLO"),
                Some("FUNDACAO EXEMPLO"),
            ),
            ("DEBITO SEGURO EXEMPLO", None, Some("SEGURO EXEMPLO")),
            (
                "Pix recebido de BELTRANO MOURA",
                None,
                Some("BELTRANO MOURA"),
            ),
        ] {
            assert_eq!(
                fornecedor(desc, forn).as_deref(),
                esperado,
                "{desc} {forn:?}"
            );
        }
    }
}
