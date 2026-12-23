//! Corte do passado (spec 19 §3.5). Dados fictícios.

use sbf_planejamento::{
    Alteracao, Autor, Banco, Centavos, Certeza, Competencia, Data, Filtro, Fonte, Frequencia,
    Natureza, NovoRecorrente, Periodo, Planejamento, PlanejamentoSqlite, Prazo, SemSaldos, Versao,
};

fn comp(mes: u8) -> Competencia {
    Competencia { ano: 2026, mes }
}

fn data(mes: u8, dia: u8) -> Data {
    Data::nova(2026, mes, dia).expect("data")
}

/// Um compromisso mensal de 500,00 no dia 5, desde agosto, e o acompanhamento começando em
/// 1º de outubro.
fn servico() -> (PlanejamentoSqlite, String) {
    let mut s = PlanejamentoSqlite::novo(Banco::em_memoria().expect("banco"), Box::new(SemSaldos));
    let id = s
        .aplicar(
            Alteracao::CriarRecorrente {
                recorrente: NovoRecorrente {
                    nome: "Aluguel Exemplo".into(),
                    grupo: "Essencial".into(),
                    subgrupo: None,
                    posicao: 1,
                    natureza: Natureza::Saida,
                    prazo: Prazo::SemFim,
                    primeira_versao: Versao {
                        id: String::new(),
                        desde: comp(8),
                        valor: Some(Centavos(50_000)),
                        certeza: Certeza::Confirmado,
                        fonte: Fonte::Usuario,
                        frequencia: Frequencia::Mensal { dia: 5 },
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
        .expect("criar")
        .alvo;
    s.definir_inicio_do_acompanhamento(data(10, 1))
        .expect("início");
    (s, id)
}

#[test]
fn o_ciclo_antigo_continua_consultavel_mas_nao_cobra_nada() {
    let (s, _) = servico();
    let setembro = Periodo::MesCivil(comp(9));
    let c = s
        .controle(&setembro, Filtro::Todos, None, data(10, 20))
        .expect("controle");
    assert_eq!(c.linhas.len(), 1, "a ocorrência segue visível");
    assert_eq!(c.resumo.em_atraso, Centavos(0));
    assert_eq!(c.resumo.saidas_de_caixa_previstas, Centavos(0));
    assert_eq!(c.resumo.livre_apos_compromissos, Centavos(0));
    for filtro in [Filtro::APagar, Filtro::EmAtraso] {
        let c = s
            .controle(&setembro, filtro, None, data(10, 20))
            .expect("controle");
        assert!(c.linhas.is_empty(), "{filtro:?}");
    }
}

#[test]
fn o_que_venceu_depois_do_inicio_segue_cobrando() {
    let (s, _) = servico();
    let c = s
        .controle(
            &Periodo::MesCivil(comp(11)),
            Filtro::Todos,
            None,
            data(11, 20),
        )
        .expect("controle");
    // Outubro está atrasado; agosto e setembro não.
    assert_eq!(c.atrasadas_de_antes.len(), 1);
    assert_eq!(c.atrasadas_de_antes[0].id.competencia, comp(10));
    assert_eq!(c.resumo.em_atraso, Centavos(100_000));
}

#[test]
fn o_calendario_nao_soma_o_que_o_corte_tirou() {
    let (s, _) = servico();
    let meses = s.calendario(comp(9), 2, data(9, 20)).expect("calendário");
    assert_eq!(meses[0].saidas_de_caixa, Centavos(0));
    assert_eq!(meses[1].saidas_de_caixa, Centavos(50_000));
}
