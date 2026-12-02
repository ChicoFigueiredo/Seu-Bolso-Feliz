//! O gravador serve a outras fontes além dos mensageiros (o compartilhar do Chico Hub, spec 18):
//! identidade própria (origem, fonte) e o dia do documento escolhido por quem grava.

#![allow(clippy::unwrap_used, clippy::expect_used)]

use rusqlite::Connection;
use sbf_mensageiros::gravador::{Destino, Gravador, Identidade};
use sbf_mensageiros::modelo::Mensagem;

const SQL_BASE: &str = include_str!("../../sbf-inventario/sql/0001-base-bun-v2.sql");

const HUB: Identidade = Identidade {
    nome: "hub",
    fonte: "celular:hub",
    tipo_da_fonte: "celular",
    descricao: "Celular (compartilhar do Chico Hub)",
};

fn mensagem(id: &str) -> Mensagem {
    Mensagem {
        id: id.to_owned(),
        conversa: "hub".to_owned(),
        // 2026-12-02T01:20:00Z, que em São Paulo ainda é 01/12.
        quando: 1_796_174_400,
        texto: None,
        anexo: None,
    }
}

fn cofre() -> (tempfile::TempDir, Connection) {
    let pasta = tempfile::tempdir().unwrap();
    let c = Connection::open(pasta.path().join("inventario.sqlite")).unwrap();
    c.execute_batch(SQL_BASE).unwrap();
    (pasta, c)
}

#[test]
fn grava_com_a_identidade_dada_e_o_dia_escolhido() {
    let (pasta, c) = cofre();
    let arquivo = pasta.path().join("a.png");
    std::fs::write(&arquivo, b"imagem ficticia").unwrap();
    let mut g = Gravador::com_identidade(&c, pasta.path(), HUB);
    let destino = g
        .gravar_em(
            &mensagem("envio0000000000001"),
            "hub:envio0000000000001",
            "a.png",
            "png",
            &arquivo,
            Some("2026-12-01"),
        )
        .unwrap();
    assert_eq!(destino, Destino::Novo);
    assert_eq!(g.contadores.conteudos_novos, 1);
    g.fechar("concluida").unwrap();

    let (tipo, desc): (String, String) = c
        .query_row(
            "SELECT tipo, descricao FROM fonte WHERE id = 'celular:hub'",
            [],
            |l| Ok((l.get(0)?, l.get(1)?)),
        )
        .unwrap();
    assert_eq!(tipo, "celular");
    assert_eq!(desc, "Celular (compartilhar do Chico Hub)");
    let (origin_type, fonte, chave, mensagem_ref): (String, String, String, String) = c
        .query_row(
            "SELECT origin_type, fonte_id, origin_key, mensagem_ref FROM origem",
            [],
            |l| Ok((l.get(0)?, l.get(1)?, l.get(2)?, l.get(3)?)),
        )
        .unwrap();
    assert_eq!(origin_type, "hub");
    assert_eq!(fonte, "celular:hub");
    assert_eq!(chave, "hub:envio0000000000001");
    assert_eq!(mensagem_ref, "hub/envio0000000000001");
    let (dia, tipo_do_dia, mime): (String, String, String) = c
        .query_row(
            "SELECT data_chave, data_chave_tipo, mime_type FROM achado",
            [],
            |l| Ok((l.get(0)?, l.get(1)?, l.get(2)?)),
        )
        .unwrap();
    assert_eq!(dia, "2026-12-01", "o dia de São Paulo, não o do UTC");
    assert_eq!(tipo_do_dia, "mensagem");
    assert_eq!(mime, "image/png");
}

#[test]
fn o_mesmo_conteudo_com_outra_chave_e_uma_origem_a_mais() {
    let (pasta, c) = cofre();
    let arquivo = pasta.path().join("a.png");
    std::fs::write(&arquivo, b"imagem ficticia").unwrap();
    let mut g = Gravador::com_identidade(&c, pasta.path(), HUB);
    for id in ["envio0000000000001", "envio0000000000002"] {
        g.gravar_em(
            &mensagem(id),
            &format!("hub:{id}"),
            "a.png",
            "png",
            &arquivo,
            None,
        )
        .unwrap();
    }
    assert_eq!(g.contadores.conteudos_novos, 1);
    assert_eq!(g.contadores.novos, 2);
    let n = |sql: &str| c.query_row(sql, [], |l| l.get::<_, i64>(0)).unwrap();
    assert_eq!(n("SELECT count(*) FROM achado"), 1);
    assert_eq!(n("SELECT count(*) FROM origem"), 2);
    // A mesma chave de novo não grava nada.
    let repetido = g
        .gravar_em(
            &mensagem("envio0000000000001"),
            "hub:envio0000000000001",
            "a.png",
            "png",
            &arquivo,
            None,
        )
        .unwrap();
    assert_eq!(repetido, Destino::Repetido);
    assert_eq!(n("SELECT count(*) FROM origem"), 2);
}
