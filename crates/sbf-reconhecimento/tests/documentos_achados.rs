//! A fonte de documentos dos vigias sobre um cofre fictício.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::path::Path;

use rusqlite::Connection;
use sbf_inventario::banco::Inventario;
use sbf_inventario::caixa_de_entrada::{self as caixa, Canal, Chegada, Estado, Leitura};
use sbf_planejamento::{Centavos, Competencia, Data, DocumentoAchado};
use sbf_reconhecimento::documentos_achados::DocumentosDoCofre;
use sbf_regras::catalogo::Catalogo;
use sbf_regras::{Campo, DeOnde, Estado as EstadoDaRegra, Reconhecimento, Valor};

fn chegar(cofre: &Path, sha: &str, tipo: Option<&str>, canal: Canal) {
    let banco = cofre.join("inventario.sqlite");
    if !banco.exists() {
        let mut inventario = Inventario::abrir(&banco).unwrap();
        inventario.migrar(cofre.join("copia.sqlite")).unwrap();
    }
    let conn = Connection::open(banco).unwrap();
    let leitura = Leitura {
        content_hash: sha.to_owned(),
        nome: format!("{}.pdf", &sha[..4]),
        tipo: tipo.map(str::to_owned),
        resumo: None,
        estado: Estado::Pronto,
    };
    let chegada = Chegada {
        canal,
        reabrir: false,
    };
    caixa::registrar(&conn, &leitura, &chegada).unwrap();
}

fn ler_como(cofre: &Path, sha: &str, tipo: &str, campos: &[(&str, Valor)]) {
    let r = Reconhecimento {
        regra: "padrao-exemplo".into(),
        versao: 1,
        checksum: "c".into(),
        tipo_documental: tipo.into(),
        estado: EstadoDaRegra::Ativa,
        campos: campos
            .iter()
            .map(|(nome, valor)| {
                (
                    (*nome).to_owned(),
                    Campo {
                        valor: valor.clone(),
                        de_onde: DeOnde::Dica {
                            nome: (*nome).to_owned(),
                        },
                    },
                )
            })
            .collect::<BTreeMap<_, _>>(),
        leitor: None,
        revisar: false,
        motivos: Vec::new(),
        evidencias: Vec::new(),
        exibir: Vec::new(),
        propostas: Vec::new(),
        identidade: None,
        repetido_de: None,
        chave: sha.to_owned(),
    };
    Catalogo::abrir(&cofre.join("regras.sqlite"))
        .unwrap()
        .registrar_proposta(&r, sha)
        .unwrap();
}

fn documentos(cofre: &Path) -> Vec<DocumentoAchado> {
    DocumentosDoCofre::novo(cofre)
        .ler(Data::nova(2020, 1, 1).unwrap())
        .unwrap()
}

#[test]
fn os_campos_gravados_viram_o_documento_achado_e_o_resto_entra_sem_campos() {
    let pasta = tempfile::tempdir().unwrap();
    let cofre = pasta.path();
    assert!(documentos(cofre).is_empty(), "cofre sem inventário");
    let pix = "a".repeat(64);
    let box_atrasado = "b".repeat(64);
    let solto = "c".repeat(64);
    chegar(cofre, &pix, Some("Comprovante"), Canal::Telegram);
    chegar(cofre, &box_atrasado, Some("Documento"), Canal::Pasta);
    chegar(cofre, &solto, None, Canal::Gmail);
    ler_como(
        cofre,
        &pix,
        "comprovante-pix-exemplo",
        &[
            ("valor_centavos", Valor::Centavos(4_500)),
            ("data", Valor::Data("2026-11-09".into())),
            ("favorecido", Valor::Texto("Loja Exemplo".into())),
            (
                "documento_favorecido",
                Valor::Texto("***.123.456-**".into()),
            ),
        ],
    );
    ler_como(
        cofre,
        &box_atrasado,
        "recibo-do-box",
        &[
            ("data", Valor::Data("2026-10-27".into())),
            ("data_pagamento", Valor::Data("2026-12-15".into())),
        ],
    );
    let lidos = documentos(cofre);
    let de = |sha: &str| lidos.iter().find(|d| d.sha256 == sha).unwrap();
    let d = de(&pix);
    assert_eq!(d.tipo, "comprovante");
    assert!(d.comprova_pagamento && d.canal_filtrado);
    assert_eq!(d.valor, Some(Centavos(4_500)));
    assert_eq!(d.favorecido.as_deref(), Some("Loja Exemplo"));
    assert_eq!(d.doc.as_deref(), Some("***.123.456-**"));
    assert_eq!(d.competencia, None);
    let d = de(&box_atrasado);
    assert_eq!(d.data, Data::nova(2026, 12, 15));
    assert_eq!(
        d.competencia,
        Some(Competencia { ano: 2026, mes: 10 }),
        "pago em atraso: o mês é o da referência"
    );
    assert!(!d.canal_filtrado);
    let d = de(&solto);
    assert_eq!(
        (d.tipo.as_str(), d.valor, d.comprova_pagamento),
        ("", None, false)
    );
}
