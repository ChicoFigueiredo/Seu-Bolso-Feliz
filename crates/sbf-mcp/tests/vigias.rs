//! As ferramentas dos vigias contra o serviço real. Dados fictícios.
#![allow(clippy::unwrap_used)]

#[path = "../../sbf-triagem/tests/ajuda/mod.rs"]
#[allow(unused_imports)]
mod ajuda;

use std::sync::Arc;

use ajuda::banco_limpo;
use sbf_mcp::Nucleo;
use sbf_mcp::vigias::*;
use sbf_planejamento::{
    Alteracao, Autor, Banco, Centavos, Certeza, Competencia, Data, Fonte, FonteDeMovimentos,
    Frequencia, MovimentoDoExtrato, Natureza, NovoRecorrente, Planejamento, PlanejamentoSqlite,
    Prazo, SemSaldos, Versao,
};
use serde_json::json;

const CNPJ: &str = "11222333000181";

struct Extrato;

impl FonteDeMovimentos for Extrato {
    fn movimentos(&self, _: Data, _: Data) -> Vec<MovimentoDoExtrato> {
        let hoje = Data::hoje_em_sao_paulo();
        vec![MovimentoDoExtrato {
            movimento: "pluggy:txn_1".into(),
            data: hoje,
            valor: Centavos(-5_000),
            conta_do_extrato: "Conta Exemplo".into(),
            descricao: format!("PIX ENVIADO {CNPJ}"),
            tipo: "debito".into(),
            contraparte: Some("Loja Exemplo".into()),
            contraparte_doc: Some(CNPJ.into()),
            cnpj_do_comerciante: None,
        }]
    }
}

#[test]
fn definir_rodar_e_ler_as_perguntas_sem_devolver_o_cnpj() {
    let banco = banco_limpo();
    let cofre = banco.caminho.parent().unwrap().to_path_buf();
    let arquivo = cofre.join("planejamento.sqlite");
    let abrir = {
        let arquivo = arquivo.clone();
        move || {
            PlanejamentoSqlite::novo(Banco::abrir(&arquivo).unwrap(), Box::new(SemSaldos))
                .com_movimentos(Box::new(Extrato))
        }
    };
    let competencia = Competencia::de_data(Data::hoje_em_sao_paulo());
    let rec = abrir()
        .aplicar(
            Alteracao::CriarRecorrente {
                recorrente: NovoRecorrente {
                    nome: "Compromisso Exemplo".into(),
                    grupo: "Geral".into(),
                    subgrupo: None,
                    posicao: 1,
                    natureza: Natureza::Saida,
                    prazo: Prazo::SemFim,
                    primeira_versao: Versao {
                        id: String::new(),
                        desde: competencia,
                        valor: Some(Centavos(5_000)),
                        certeza: Certeza::Confirmado,
                        fonte: Fonte::Usuario,
                        frequencia: Frequencia::Mensal {
                            dia: Data::hoje_em_sao_paulo().dia.min(28),
                        },
                        conta: None,
                        centro: None,
                        fornecedor: None,
                        categoria: None,
                        nota: None,
                    },
                },
                origem: None,
            },
            Autor::Usuario,
        )
        .unwrap()
        .alvo;
    let arquivo_do_backup = arquivo.clone();
    let nucleo = Nucleo::novo(&banco.caminho, None)
        .unwrap()
        .com_planejamento(Arc::new(move || {
            Ok(Box::new(abrir()) as Box<dyn Planejamento>)
        }))
        .com_arquivo_do_planejamento(&arquivo_do_backup);
    let plano = nucleo.plano().unwrap();
    let vigia = |doc: &str| {
        json!({"id": "v1", "estado": "ativo", "faixa": null,
               "procura": {"tipo": "banco", "conta": null, "quem": {"texto": null, "nome": null, "doc": doc}}})
    };
    let definir = |doc: &str| {
        plano
            .vigias_definir(&PedidoDeDefinirVigias {
                recorrente: rec.clone(),
                desde: competencia.to_string(),
                vigias: Some(vec![vigia(doc)]),
            })
            .unwrap()
    };
    let definido = definir(CNPJ).to_string();
    assert!(!definido.contains(CNPJ), "{definido}");
    assert!(
        cofre.join("backups/mcp").is_dir(),
        "backup antes de escrever"
    );
    // Devolver o documento mascarado não apaga o que estava.
    definir("[CNPJ]");

    let rodada = plano.vigias_rodar().unwrap();
    assert_eq!(
        rodada["conciliados"].as_array().unwrap().len(),
        1,
        "{rodada}"
    );
    let lidas = plano
        .vigias_perguntas(&PedidoDePerguntas {
            recorrente: Some(rec.clone()),
        })
        .unwrap()
        .to_string();
    assert!(
        lidas.contains("Compromisso") || lidas.contains("\"v1\""),
        "{lidas}"
    );
    assert!(!lidas.contains(CNPJ), "{lidas}");

    let erro = plano
        .vigias_responder(&PedidoDeResposta {
            pergunta: "nao-existe".into(),
            resposta: json!({"tipo": "talvez"}),
        })
        .unwrap_err();
    assert!(erro.contains("resposta inválida"), "{erro}");
}
