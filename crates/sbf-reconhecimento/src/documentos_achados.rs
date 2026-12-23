//! A fonte de documentos dos vigias (spec 19 §3): o que a Caixa de entrada do inventário e os
//! padrões já gravaram de cada documento. **Não abre nem relê arquivo**: o que não tem campos
//! gravados entra sem campos.
//!
//! Só lê. Fica de fora o que o usuário resolveu ou dispensou na Caixa de entrada, o que ainda
//! está em leitura e o repetido pelo padrão (o mesmo documento por outro canal).
//!
//! # Os nomes de campo que os vigias entendem
//!
//! Os padrões dão o nome que quiserem aos campos; vale o primeiro desta tabela que existir.
//!
//! | Dado | Nomes aceitos |
//! |---|---|
//! | valor | `valor_centavos`, `total_centavos`, `liquido_centavos` |
//! | favorecido | `favorecido`, `beneficiario`, `recebedor`, `emitente`, `cedente` |
//! | documento (CPF/CNPJ) | `documento_favorecido`, `cnpj_beneficiario`, `cnpj_favorecido`, `cnpj_emitente`, `cnpj` |
//! | data | `data_pagamento`, `data` |
//! | vencimento | `vencimento` |
//! | competência | `competencia`; sem ele, o mês do `vencimento` (ou da `data`) de quem tem `data_pagamento` à parte |

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags};
use sbf_planejamento::{Centavos, Competencia, Data, DocumentoAchado, FonteDeDocumentos};
use sbf_regras::{Campo, Valor};

use crate::regras::ARQUIVO_DAS_REGRAS;

const VALOR: &[&str] = &["valor_centavos", "total_centavos", "liquido_centavos"];
const FAVORECIDO: &[&str] = &[
    "favorecido",
    "beneficiario",
    "recebedor",
    "emitente",
    "cedente",
];
const DOCUMENTO: &[&str] = &[
    "documento_favorecido",
    "cnpj_beneficiario",
    "cnpj_favorecido",
    "cnpj_emitente",
    "cnpj",
];
const DATA_DO_PAGAMENTO: &str = "data_pagamento";

/// Os documentos do cofre.
#[derive(Debug, Clone)]
pub struct DocumentosDoCofre {
    cofre: PathBuf,
}

impl DocumentosDoCofre {
    #[must_use]
    pub fn novo(cofre: &Path) -> Self {
        Self {
            cofre: cofre.to_owned(),
        }
    }

    /// Os documentos que chegaram (pela data de origem) ou que datam de `desde` em diante.
    ///
    /// # Errors
    /// O inventário ou o catálogo não abre (sem conteúdo de documento na mensagem).
    pub fn ler(&self, desde: Data) -> Result<Vec<DocumentoAchado>, String> {
        let inventario = self.cofre.join("inventario.sqlite");
        if !inventario.is_file() {
            return Ok(Vec::new());
        }
        let conn = Connection::open_with_flags(&inventario, OpenFlags::SQLITE_OPEN_READ_ONLY)
            .map_err(|_| "não deu para ler o inventário")?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(|_| "não deu para ler o inventário")?;
        let linhas = caixa(&conn).map_err(|_| "não deu para ler a Caixa de entrada")?;
        let mut gravados =
            sbf_regras::catalogo::campos_das_entradas(&self.cofre.join(ARQUIVO_DAS_REGRAS))
                .map_err(|_| "não deu para ler o catálogo de regras")?;
        Ok(linhas
            .into_iter()
            .filter_map(|l| {
                let r = gravados.remove(&l.sha256);
                if r.as_ref().is_some_and(|r| r.repetido_de.is_some()) {
                    return None;
                }
                let tipo = r.as_ref().map_or_else(
                    || tipo_do_rotulo(l.tipo.as_deref().unwrap_or_default()),
                    |r| tipo_de_documento(&r.tipo_documental),
                );
                let campos = r.map(|r| r.campos).unwrap_or_default();
                Some(achado(l, tipo, &campos))
            })
            .filter(|d| {
                [d.chegou, d.data, d.vencimento]
                    .iter()
                    .any(|x| *x >= Some(desde))
            })
            .collect())
    }
}

impl FonteDeDocumentos for DocumentosDoCofre {
    /// Sem como ler, nenhum documento: os vigias não agem sobre o que não veem.
    fn documentos(&self, desde: Data) -> Vec<DocumentoAchado> {
        self.ler(desde).unwrap_or_default()
    }
}

struct Linha {
    sha256: String,
    nome: String,
    canal: String,
    tipo: Option<String>,
    /// AAAA-MM-DD da origem mais antiga; sem origem, da entrada na Caixa.
    chegou: String,
}

/// A data que vale é a de origem do arquivo (`local_mtime`, `gmail_date`): o acervo antigo
/// entra na Caixa muito depois de existir.
fn caixa(conn: &Connection) -> rusqlite::Result<Vec<Linha>> {
    let existe: i64 = conn.query_row(
        "SELECT COUNT(*) FROM sqlite_master WHERE type = 'table' AND name = 'caixa_entrada'",
        [],
        |l| l.get(0),
    )?;
    if existe == 0 {
        return Ok(Vec::new());
    }
    conn.prepare(
        "SELECT c.content_hash, c.nome, c.canal, c.tipo,
                substr(coalesce(o.data, c.chegou_em), 1, 10)
         FROM caixa_entrada c
         LEFT JOIN (SELECT content_hash, min(coalesce(local_mtime, gmail_date)) AS data
                    FROM origem WHERE content_hash IS NOT NULL GROUP BY content_hash) o
                ON o.content_hash = c.content_hash
         WHERE c.situacao = 'aberta' AND c.estado <> 'processando'
         ORDER BY c.chegou_em, c.content_hash",
    )?
    .query_map([], |l| {
        Ok(Linha {
            sha256: l.get(0)?,
            nome: l.get(1)?,
            canal: l.get(2)?,
            tipo: l.get(3)?,
            chegou: l.get(4)?,
        })
    })?
    .collect()
}

/// O tipo que os vigias comparam, a partir do `tipo_documental` do padrão (`conta-vivo` →
/// `conta`, `comprovante-pix-c6` → `comprovante`).
#[must_use]
pub fn tipo_de_documento(tipo_documental: &str) -> String {
    const PREFIXOS: &[(&str, &str)] = &[
        ("comprovante", "comprovante"),
        ("recibo", "comprovante"),
        ("contracheque", "contracheque"),
        ("boleto", "boleto"),
        ("fatura", "fatura"),
        ("invoice", "fatura"),
        ("conta", "conta"),
        ("contrato", "contrato"),
        ("nota", "nota_fiscal"),
    ];
    let t = tipo_documental.trim().to_lowercase();
    PREFIXOS
        .iter()
        .find(|(p, _)| t.starts_with(p))
        .map_or(t.clone(), |(_, tipo)| (*tipo).to_owned())
}

/// O rótulo da Caixa de entrada de volta ao tipo; "Documento" não diz nada.
fn tipo_do_rotulo(rotulo: &str) -> String {
    match rotulo {
        "" | "Documento" => String::new(),
        "Nota fiscal" => "nota_fiscal".to_owned(),
        outro => tipo_de_documento(outro),
    }
}

fn achado(l: Linha, tipo: String, campos: &BTreeMap<String, Campo>) -> DocumentoAchado {
    let primeiro = |nomes: &[&str]| nomes.iter().find_map(|n| campos.get(*n).map(|c| &c.valor));
    let texto = |nomes: &[&str]| match primeiro(nomes) {
        Some(Valor::Texto(t)) if !t.trim().is_empty() => Some(t.trim().to_owned()),
        _ => None,
    };
    let data = |nome: &str| match campos.get(nome).map(|c| &c.valor) {
        Some(Valor::Data(d)) => Data::de_iso(d),
        _ => None,
    };
    let pagamento = data(DATA_DO_PAGAMENTO);
    let vencimento = data("vencimento");
    let referencia = data("data");
    let competencia = match campos.get("competencia").map(|c| &c.valor) {
        Some(Valor::Competencia(c) | Valor::Texto(c)) => competencia_de(c),
        _ => None,
    }
    // Pago em atraso: quem diz de que mês é a conta é o vencimento, não o dia do pagamento.
    .or_else(|| {
        pagamento
            .and(vencimento.or(referencia))
            .map(Competencia::de_data)
    });
    DocumentoAchado {
        sha256: l.sha256,
        nome: l.nome,
        favorecido: texto(FAVORECIDO),
        doc: texto(DOCUMENTO),
        valor: match primeiro(VALOR) {
            Some(Valor::Centavos(c)) => Some(Centavos(*c)),
            _ => None,
        },
        data: pagamento.or(referencia),
        vencimento,
        competencia,
        comprova_pagamento: tipo == "comprovante",
        canal_filtrado: matches!(l.canal.as_str(), "gmail" | "telegram" | "arrastado"),
        chegou: Data::de_iso(&l.chegou),
        tipo,
    }
}

/// `AAAA-MM` ou `MM/AAAA`.
fn competencia_de(texto: &str) -> Option<Competencia> {
    let t = texto.trim();
    let iso = match t.split_once('/') {
        Some((m, a)) => format!("{a}-{m:0>2}-01"),
        None => format!("{t}-01"),
    };
    Data::de_iso(&iso).map(Competencia::de_data)
}
